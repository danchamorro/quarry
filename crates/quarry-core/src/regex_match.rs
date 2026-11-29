use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use regex::bytes::{Regex, RegexBuilder};

use crate::{CaseSensitivity, QuarryError};

/// Maximum UTF-8 byte length accepted for a user-supplied regular expression pattern.
pub const MAX_REGEX_PATTERN_BYTES: usize = 4_096;

/// Maximum compiled NFA/program memory budget passed to `regex::bytes::RegexBuilder::size_limit`.
pub const MAX_REGEX_COMPILED_SIZE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum lazy DFA cache budget passed to `regex::bytes::RegexBuilder::dfa_size_limit`.
pub const MAX_REGEX_DFA_SIZE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum syntax nesting depth passed to `regex::bytes::RegexBuilder::nest_limit`.
pub const MAX_REGEX_NEST_LIMIT: u32 = 64;

/// Maximum number of `FilterOperator::Regex` predicates permitted in a single compound filter
/// query, bounding aggregate compiled-regex and lazy-DFA memory across all rules.
pub const MAX_FILTER_REGEX_PREDICATES: usize = 16;

/// Maximum worker-exclusive regex matcher copies created for parallel scans.
///
/// Keeping per-worker copies bounded ensures total compiled-NFA and lazy-DFA memory stays
/// within the original single-regex budget while eliminating cross-core cache-pool contention.
pub(crate) const MAX_PARALLEL_REGEX_WORKERS: usize = 16;

/// Compiles a bounded `regex::bytes::Regex` for per-field matching.
///
/// Patterns are evaluated in Unicode mode (`.unicode(true)`) with per-field `^`/`$`
/// anchors (`.multi_line(false)`) and explicit pattern-length, compiled-size, DFA-size,
/// and nesting bounds so pathological patterns are rejected during validation instead of
/// consuming unbounded memory or stack depth.
///
/// When `case_sensitivity` is [`CaseSensitivity::Insensitive`], regex matching uses
/// Unicode simple case folding (as opposed to literal mode's ASCII case folding).
pub(crate) fn compile_bounded_regex(
    pattern: &[u8],
    case_sensitivity: CaseSensitivity,
) -> Result<Regex, String> {
    compile_bounded_regex_with_limits(
        pattern,
        case_sensitivity,
        MAX_REGEX_COMPILED_SIZE_BYTES,
        MAX_REGEX_DFA_SIZE_BYTES,
    )
}

/// Compiles a bounded `regex::bytes::Regex` with caller-supplied compiled-size and lazy-DFA caps.
pub(crate) fn compile_bounded_regex_with_limits(
    pattern: &[u8],
    case_sensitivity: CaseSensitivity,
    size_limit: usize,
    dfa_size_limit: usize,
) -> Result<Regex, String> {
    if pattern.is_empty() {
        return Err("regex pattern must not be empty".to_owned());
    }
    if pattern.len() > MAX_REGEX_PATTERN_BYTES {
        return Err(format!(
            "regex pattern exceeds the {MAX_REGEX_PATTERN_BYTES}-byte limit"
        ));
    }
    let pattern_str =
        std::str::from_utf8(pattern).map_err(|_| "regex pattern must be valid UTF-8".to_owned())?;

    RegexBuilder::new(pattern_str)
        .unicode(true)
        .multi_line(false)
        .case_insensitive(case_sensitivity == CaseSensitivity::Insensitive)
        .size_limit(size_limit)
        .dfa_size_limit(dfa_size_limit)
        .nest_limit(MAX_REGEX_NEST_LIMIT)
        .build()
        .map_err(|error| match error {
            regex::Error::CompiledTooBig(limit) => {
                format!("compiled regular expression exceeds the {limit}-byte size limit")
            }
            other => format!("invalid regular expression: {other}"),
        })
}

type WorkerBuilder<T> = Box<dyn Fn(usize, usize) -> Option<T> + Send + Sync>;

/// Computes the per-worker compiled-NFA and lazy-DFA limits for `max_entries` dedicated worker
/// regex instances alongside the coordinator/fallback `shared` instance.
///
/// Dividing by `max_entries + 1` ensures that whenever a pattern compiles within the per-worker
/// NFA limit, the `shared` instance plus all `max_entries` worker instances combined stay within
/// `MAX_REGEX_COMPILED_SIZE_BYTES`, and all `max_entries` worker lazy-DFA caches combined stay
/// strictly below `MAX_REGEX_DFA_SIZE_BYTES` (with `shared` retaining its full fallback budget
/// for stitched boundary rows or patterns exceeding the split worker limit).
pub(crate) const fn parallel_worker_regex_budgets(max_entries: usize) -> (usize, usize) {
    let denom = max_entries.saturating_add(1);
    (
        MAX_REGEX_COMPILED_SIZE_BYTES / denom,
        MAX_REGEX_DFA_SIZE_BYTES / denom,
    )
}

struct CacheState<T> {
    entries: Vec<(ThreadId, Arc<T>)>,
    in_flight: usize,
    disabled: bool,
}

struct SlotReservation<'a, T> {
    state: &'a Mutex<CacheState<T>>,
    active: bool,
}

impl<T> Drop for SlotReservation<'_, T> {
    fn drop(&mut self) {
        if self.active {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.in_flight = guard.in_flight.saturating_sub(1);
        }
    }
}

struct ThreadMatcherCache<T> {
    state: Mutex<CacheState<T>>,
    builder: WorkerBuilder<T>,
    max_entries: usize,
    per_worker_size: usize,
    per_worker_dfa: usize,
}

/// Bounded per-thread matcher cache giving each parallel worker OS thread its own `Regex`
/// instance so `regex::bytes::Regex`'s internal `Pool` always hits its lock-free owner fast path.
///
/// Non-regex and single-threaded jobs construct `new_shared`, which bypasses locking completely.
pub(crate) struct ParallelWorkerPool<T> {
    shared: Arc<T>,
    per_thread: Option<ThreadMatcherCache<T>>,
}

impl<T> ParallelWorkerPool<T> {
    pub(crate) fn new_shared(shared: Arc<T>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            per_thread: None,
        })
    }

    /// Creates a bounded per-thread cache allowing up to `MAX_PARALLEL_REGEX_WORKERS` OS worker
    /// threads in the global engine pool to each lazily compile one dedicated matcher instance
    /// under [`parallel_worker_regex_budgets`].
    ///
    /// Capacity is reserved before releasing the mutex so concurrent threads never over-compile
    /// past `max_entries`. If `build_worker` returns `None` (for example, a valid regex whose
    /// compiled NFA exceeds the split per-worker budget), per-thread compilation disables itself
    /// and all threads fall back cleanly to `shared`.
    pub(crate) fn new_with_workers(
        shared: Arc<T>,
        worker_count: usize,
        build_worker: impl Fn(usize, usize) -> Option<T> + Send + Sync + 'static,
    ) -> Arc<Self> {
        if worker_count <= 1 {
            return Self::new_shared(shared);
        }
        Self::new_with_cap(shared, MAX_PARALLEL_REGEX_WORKERS, build_worker)
    }

    fn new_with_cap(
        shared: Arc<T>,
        max_entries: usize,
        build_worker: impl Fn(usize, usize) -> Option<T> + Send + Sync + 'static,
    ) -> Arc<Self> {
        if max_entries == 0 {
            return Self::new_shared(shared);
        }
        let (per_worker_size, per_worker_dfa) = parallel_worker_regex_budgets(max_entries);
        Arc::new(Self {
            shared,
            per_thread: Some(ThreadMatcherCache {
                state: Mutex::new(CacheState {
                    entries: Vec::with_capacity(max_entries),
                    in_flight: 0,
                    disabled: false,
                }),
                builder: Box::new(build_worker),
                max_entries,
                per_worker_size,
                per_worker_dfa,
            }),
        })
    }

    pub(crate) fn checkout(&self) -> Arc<T> {
        let Some(cache) = &self.per_thread else {
            return Arc::clone(&self.shared);
        };
        let tid = std::thread::current().id();
        let mut reservation = {
            let mut guard = cache.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, item)) = guard.entries.iter().find(|(owner, _)| *owner == tid) {
                return Arc::clone(item);
            }
            if guard.disabled || guard.entries.len() + guard.in_flight >= cache.max_entries {
                return Arc::clone(&self.shared);
            }
            guard.in_flight += 1;
            SlotReservation {
                state: &cache.state,
                active: true,
            }
        };

        // Compile outside the lock so concurrent worker threads do not serialize compilation.
        // If `builder` panics, `SlotReservation::drop` releases `in_flight`.
        let built = (cache.builder)(cache.per_worker_size, cache.per_worker_dfa);

        let mut guard = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        reservation.active = false;
        guard.in_flight = guard.in_flight.saturating_sub(1);
        match built {
            Some(item) => {
                let arc = Arc::new(item);
                guard.entries.push((tid, Arc::clone(&arc)));
                arc
            }
            None => {
                guard.disabled = true;
                Arc::clone(&self.shared)
            }
        }
    }
}

/// Validates a regular expression against Quarry's syntax and resource bounds.
pub fn validate_regex(
    pattern: &[u8],
    case_sensitivity: CaseSensitivity,
) -> Result<(), QuarryError> {
    compile_bounded_regex(pattern, case_sensitivity)
        .map(|_| ())
        .map_err(QuarryError::InvalidRegex)
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_REGEX_NEST_LIMIT, MAX_REGEX_PATTERN_BYTES, compile_bounded_regex, validate_regex,
    };
    use crate::{CaseSensitivity, QuarryError};

    #[test]
    fn rejects_empty_oversized_invalid_utf8_syntax_deep_nesting_and_huge_compiled_regex() {
        let err = compile_bounded_regex(b"", CaseSensitivity::Sensitive).unwrap_err();
        assert!(err.contains("must not be empty"), "got: {err}");

        let too_long = vec![b'a'; MAX_REGEX_PATTERN_BYTES + 1];
        let err = compile_bounded_regex(&too_long, CaseSensitivity::Sensitive).unwrap_err();
        assert!(err.contains("4096-byte limit"), "got: {err}");

        let err = compile_bounded_regex(b"\xff\xfe", CaseSensitivity::Sensitive).unwrap_err();
        assert!(err.contains("valid UTF-8"), "got: {err}");

        let err = compile_bounded_regex(b"[unclosed", CaseSensitivity::Sensitive).unwrap_err();
        assert!(err.contains("invalid regular expression"), "got: {err}");

        let depth = (MAX_REGEX_NEST_LIMIT as usize) + 16;
        let mut deeply_nested = String::with_capacity(depth * 2 + 1);
        for _ in 0..depth {
            deeply_nested.push('(');
        }
        deeply_nested.push('a');
        for _ in 0..depth {
            deeply_nested.push(')');
        }
        let err = compile_bounded_regex(deeply_nested.as_bytes(), CaseSensitivity::Sensitive)
            .unwrap_err();
        assert!(err.contains("invalid regular expression"), "got: {err}");

        // Large repetition explodes compiled NFA size beyond MAX_REGEX_COMPILED_SIZE_BYTES.
        let err = compile_bounded_regex(b"a{1000000}", CaseSensitivity::Sensitive).unwrap_err();
        assert!(err.contains("size limit"), "got: {err}");

        assert!(matches!(
            validate_regex(b"[unclosed", CaseSensitivity::Sensitive),
            Err(QuarryError::InvalidRegex(_))
        ));
    }

    #[test]
    fn anchors_are_per_field_and_unicode_case_folding_applies_without_lossy_utf8() {
        let anchored = compile_bounded_regex(b"^bar$", CaseSensitivity::Sensitive).unwrap();
        assert!(anchored.is_match(b"bar"));
        assert!(!anchored.is_match(b"foo\nbar\nbaz"));

        let unicode_ci =
            compile_bounded_regex(b"^caf\xc3\xa9$", CaseSensitivity::Insensitive).unwrap();
        assert!(unicode_ci.is_match("CAFÉ".as_bytes()));
        assert!(unicode_ci.is_match("café".as_bytes()));

        let unicode_cs =
            compile_bounded_regex(b"^caf\xc3\xa9$", CaseSensitivity::Sensitive).unwrap();
        assert!(!unicode_cs.is_match("CAFÉ".as_bytes()));
        assert!(unicode_cs.is_match("café".as_bytes()));

        // Raw invalid UTF-8 bytes in a UTF-8 file are matched safely without lossy replacement.
        let raw_literal = compile_bounded_regex(b"needle", CaseSensitivity::Sensitive).unwrap();
        assert!(raw_literal.is_match(b"\xffneedle\xfe"));
        // U+FFFD replacement character is NOT synthesized for invalid bytes.
        let fffd =
            compile_bounded_regex("\u{FFFD}".as_bytes(), CaseSensitivity::Sensitive).unwrap();
        assert!(!fffd.is_match(b"\xff\xfe"));
    }

    #[test]
    fn parallel_worker_pool_reuses_thread_pinned_slots_and_falls_back_cleanly() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        use std::thread;

        use super::ParallelWorkerPool;

        // Shared mode (single worker) never allocates slots and always yields the shared item.
        let shared = Arc::new(42usize);
        let single = ParallelWorkerPool::new_with_workers(Arc::clone(&shared), 1, |_, _| Some(99));
        assert_eq!(*single.checkout(), 42);

        // Fallback when worker builder rejects (e.g. compiled size exceeds split budget).
        let fallback = ParallelWorkerPool::new_with_workers(Arc::clone(&shared), 4, |_, _| None);
        assert_eq!(*fallback.checkout(), 42);

        // Multi-worker pool assigns distinct thread-pinned instances to distinct OS threads
        // and reuses the exact same instance on subsequent checkouts from the same thread.
        let counter = Arc::new(AtomicUsize::new(1));
        let builder_counter = Arc::clone(&counter);
        let pool = ParallelWorkerPool::new_with_workers(Arc::clone(&shared), 2, move |_, _| {
            Some(builder_counter.fetch_add(1, Ordering::Relaxed))
        });
        let barrier = Arc::new(Barrier::new(2));
        let p1 = Arc::clone(&pool);
        let b1 = Arc::clone(&barrier);
        let t1 = thread::spawn(move || {
            let first_val = *p1.checkout();
            b1.wait();
            let second_val = *p1.checkout();
            (first_val, second_val)
        });
        let p2 = Arc::clone(&pool);
        let b2 = Arc::clone(&barrier);
        let t2 = thread::spawn(move || {
            let first_val = *p2.checkout();
            b2.wait();
            let second_val = *p2.checkout();
            (first_val, second_val)
        });
        let (a1, a2) = t1.join().unwrap();
        let (b1_val, b2_val) = t2.join().unwrap();
        assert_ne!(
            a1, b1_val,
            "distinct OS threads must get distinct instances"
        );
        assert_eq!(a1, a2, "thread 1 should reuse its pinned instance");
        assert_eq!(b1_val, b2_val, "thread 2 should reuse its pinned instance");

        // Cap enforcement under synchronized contention: `builder` must never be invoked more
        // than `cap` times even when `cap + 4` threads race at the exact same instant.
        let cap = 3usize;
        let builds = Arc::new(AtomicUsize::new(0));
        let build_counter = Arc::clone(&builds);
        let cap_pool = ParallelWorkerPool::new_with_cap(Arc::clone(&shared), cap, move |_, _| {
            build_counter.fetch_add(1, Ordering::SeqCst);
            // Yield briefly so racing threads overlap while slots are in flight.
            thread::yield_now();
            Some(7)
        });
        let race_barrier = Arc::new(Barrier::new(cap + 4));
        let mut handles = Vec::new();
        for _ in 0..(cap + 4) {
            let p = Arc::clone(&cap_pool);
            let b = Arc::clone(&race_barrier);
            handles.push(thread::spawn(move || {
                b.wait();
                *p.checkout()
            }));
        }
        let values: Vec<usize> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(builds.load(Ordering::SeqCst), cap);
        assert_eq!(values.iter().filter(|&&v| v == 7).count(), cap);
        assert_eq!(values.iter().filter(|&&v| v == 42).count(), 4);

        // Unwind safety: a panicking builder releases its in-flight reservation so subsequent
        // threads can still fill the slot.
        let panic_once = Arc::new(AtomicUsize::new(0));
        let panic_flag = Arc::clone(&panic_once);
        let unwind_pool = ParallelWorkerPool::new_with_cap(Arc::clone(&shared), 1, move |_, _| {
            if panic_flag.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("simulated builder panic");
            }
            Some(55)
        });
        let p_err = Arc::clone(&unwind_pool);
        assert!(thread::spawn(move || p_err.checkout()).join().is_err());
        let p_ok = Arc::clone(&unwind_pool);
        assert_eq!(thread::spawn(move || *p_ok.checkout()).join().unwrap(), 55);
    }

    #[test]
    fn parallel_worker_regex_budget_arithmetic_and_oversized_worker_fallback() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::thread;

        use super::{
            MAX_PARALLEL_REGEX_WORKERS, MAX_REGEX_COMPILED_SIZE_BYTES, MAX_REGEX_DFA_SIZE_BYTES,
            ParallelWorkerPool, compile_bounded_regex, compile_bounded_regex_with_limits,
            parallel_worker_regex_budgets,
        };

        let (per_size, per_dfa) = parallel_worker_regex_budgets(MAX_PARALLEL_REGEX_WORKERS);
        assert!(per_size > 0 && per_dfa > 0);
        assert!(
            (MAX_PARALLEL_REGEX_WORKERS + 1) * per_size <= MAX_REGEX_COMPILED_SIZE_BYTES,
            "shared + all worker NFA budgets must not exceed MAX_REGEX_COMPILED_SIZE_BYTES"
        );
        assert!(
            (MAX_PARALLEL_REGEX_WORKERS + 1) * per_dfa <= MAX_REGEX_DFA_SIZE_BYTES,
            "worker DFA budgets must stay strictly within MAX_REGEX_DFA_SIZE_BYTES"
        );

        // Find a real bounded regex whose compiled NFA fits under the full 2 MiB limit
        // but exceeds the split per-worker limit, proving clean fallback to `shared`.
        let pattern = b"a{4000}";
        let shared = Arc::new(
            compile_bounded_regex(pattern, CaseSensitivity::Sensitive)
                .expect("a{4000} should fit under the full 2 MiB compiled limit"),
        );
        assert!(
            compile_bounded_regex_with_limits(
                pattern,
                CaseSensitivity::Sensitive,
                per_size,
                per_dfa
            )
            .is_err(),
            "a{{4000}} should exceed the split per-worker compiled limit"
        );

        let attempts = Arc::new(AtomicUsize::new(0));
        let attempt_counter = Arc::clone(&attempts);
        let pool = ParallelWorkerPool::new_with_workers(
            Arc::clone(&shared),
            8,
            move |size_limit, dfa_limit| {
                attempt_counter.fetch_add(1, Ordering::SeqCst);
                compile_bounded_regex_with_limits(
                    pattern,
                    CaseSensitivity::Sensitive,
                    size_limit,
                    dfa_limit,
                )
                .ok()
            },
        );

        let haystack = vec![b'a'; 4000];
        // First thread fails split compilation, disables further retries, and falls back to shared.
        let p1 = Arc::clone(&pool);
        let h1 = haystack.clone();
        let (is_shared_1, matched_1) = thread::spawn(move || {
            let rx = p1.checkout();
            (Arc::ptr_eq(&rx, &shared), rx.is_match(&h1))
        })
        .join()
        .unwrap();
        assert!(is_shared_1);
        assert!(matched_1);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        // Second thread sees `disabled = true` and falls back to `shared` without recompiling.
        let p2 = Arc::clone(&pool);
        let h2 = haystack;
        let matched_2 = thread::spawn(move || p2.checkout().is_match(&h2))
            .join()
            .unwrap();
        assert!(matched_2);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }
}
