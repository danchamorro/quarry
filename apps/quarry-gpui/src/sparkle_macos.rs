//! Dynamic macOS Sparkle 2 bridge (`Sparkle.framework` loaded at runtime via `NSBundle`).
//!
//! Keeping Sparkle dynamically loaded means:
//! - Source builds (`cargo build` / `cargo test` / CI) compile and run with zero link-time
//!   dependency on `Sparkle.framework` and remain 100% offline.
//! - Packaged `Quarry.app` bundles carrying `Contents/Frameworks/Sparkle.framework` and a valid
//!   `SUPublicEDKey` / `SUFeedURL` in `Info.plist` gain full native macOS update notifications,
//!   release notes, EdDSA + Apple Developer ID verification, atomic swap, and one-click relaunch.
//! - Unsaved CSV edits are protected via `updater:shouldPostponeRelaunchForUpdate:untilInvokingBlock:`
//!   so Sparkle never terminates Quarry while dirty tabs or active file writes exist.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{
    MainThreadMarker, NSBundle, NSError, NSObject, NSObjectProtocol, NSSet, NSString,
};
use quarry_workbench::validate_feed_url;

const SPU_UPDATE_CHECK_UPDATES: isize = 0;

type PendingInstallHandler = Rc<RefCell<Option<RcBlock<dyn Fn()>>>>;

/// Outcome of an interactive macOS Sparkle update trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SparkleCheckOutcome {
    /// Started a normal Sparkle interactive check (`checkForUpdates:`).
    StartedSparkleCheck,
    /// A previously postponed update was ready and no dirty/busy work remains; relaunch started.
    InvokedDeferredInstall,
    /// A previously postponed update is ready, but dirty/busy work still exists; reopened review.
    ResumedUnsavedReview,
}

struct SparkleDelegateState {
    auto_check_allowed: Arc<AtomicBool>,
    include_beta: Arc<AtomicBool>,
    has_unsaved_or_busy_work: Arc<AtomicBool>,
    relaunch_review_needed: Arc<AtomicBool>,
    relaunch_wakeup: Arc<dyn Fn() + Send + Sync>,
    feed_url_override: Option<String>,
    pending_install_handler: PendingInstallHandler,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = SparkleDelegateState]
    struct QuarrySparkleDelegate;

    unsafe impl NSObjectProtocol for QuarrySparkleDelegate {}

    impl QuarrySparkleDelegate {
        /// Quarry owns the cross-platform ask-before-first-check opt-in prompt; never allow
        /// Sparkle to show a separate permission prompt on launch.
        #[unsafe(method(updaterShouldPromptForPermissionToCheckForUpdates:))]
        fn should_prompt_for_permission(&self, _updater: *mut AnyObject) -> Bool {
            Bool::NO
        }

        /// Enforce Quarry's `UpdatePreferences` as the single source of truth:
        /// manual user-initiated checks (`0`) are always allowed; background checks are allowed
        /// ONLY when the user has explicitly opted in (`auto_check_allowed == true`).
        #[unsafe(method(updater:mayPerformUpdateCheck:error:))]
        fn may_perform_update_check(
            &self,
            _updater: *mut AnyObject,
            update_check: isize,
            _error: *mut *mut NSError,
        ) -> Bool {
            if update_check == SPU_UPDATE_CHECK_UPDATES {
                Bool::YES
            } else {
                Bool::new(self.ivars().auto_check_allowed.load(Ordering::SeqCst))
            }
        }

        /// Exposes `"beta"` channel when the user opted into beta updates (default for beta
        /// builds); empty set restricts Sparkle to the default (stable) channel.
        #[unsafe(method(allowedChannelsForUpdater:))]
        fn allowed_channels(&self, _updater: *mut AnyObject) -> *mut NSSet<NSString> {
            let set = if self.ivars().include_beta.load(Ordering::SeqCst) {
                let beta = NSString::from_str("beta");
                NSSet::from_retained_slice(&[beta])
            } else {
                NSSet::new()
            };
            Retained::autorelease_return(set)
        }

        /// Returns a validated test override URL when `QUARRY_UPDATE_FEED_URL` is set, or `nil`
        /// so Sparkle uses `SUFeedURL` from `Info.plist`.
        #[unsafe(method(feedURLStringForUpdater:))]
        fn feed_url_string(&self, _updater: *mut AnyObject) -> *mut NSString {
            match &self.ivars().feed_url_override {
                Some(url) => Retained::autorelease_return(NSString::from_str(url)),
                None => null_mut(),
            }
        }

        /// Protects unsaved CSV edits and active disk writes when the user clicks "Install and
        /// Relaunch" in Sparkle: postpones relaunch and hands control back to Quarry's normal
        /// Save / Discard review flow, invoking `install_handler` only after all dirty tabs are
        /// resolved cleanly.
        #[unsafe(method(updater:shouldPostponeRelaunchForUpdate:untilInvokingBlock:))]
        fn should_postpone_relaunch(
            &self,
            _updater: *mut AnyObject,
            _item: *mut AnyObject,
            install_handler: *mut DynBlock<dyn Fn()>,
        ) -> Bool {
            if !self.ivars().has_unsaved_or_busy_work.load(Ordering::SeqCst) {
                return Bool::NO;
            }
            if install_handler.is_null() {
                return Bool::NO;
            }
            // SAFETY: Sparkle guarantees `install_handler` is a valid Objective-C block pointer
            // for the duration of this delegate callback, and `RcBlock::copy` copies/retains it
            // onto the heap so Quarry can invoke it once unsaved-edit review completes.
            if let Some(retained) = unsafe { RcBlock::copy(install_handler) } {
                *self.ivars().pending_install_handler.borrow_mut() = Some(retained);
                self.ivars()
                    .relaunch_review_needed
                    .store(true, Ordering::SeqCst);
                (self.ivars().relaunch_wakeup)();
                Bool::YES
            } else {
                Bool::NO
            }
        }

        /// Clears any retained postponed install continuation once Sparkle finishes an update cycle.
        #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
        fn did_finish_update_cycle(
            &self,
            _updater: *mut AnyObject,
            _update_check: isize,
            _error: *mut NSError,
        ) {
            self.ivars()
                .relaunch_review_needed
                .store(false, Ordering::SeqCst);
            self.ivars().pending_install_handler.borrow_mut().take();
        }
    }
);

impl QuarrySparkleDelegate {
    fn new(mtm: MainThreadMarker, state: SparkleDelegateState) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(state);
        // SAFETY: `NSObject`'s `init` is safe on a freshly allocated subclass with initialized ivars.
        unsafe { msg_send![super(this), init] }
    }
}

/// Main-thread Sparkle 2 controller owned by the GPUI application.
pub struct SparkleBridge {
    controller: Retained<AnyObject>,
    updater: Retained<AnyObject>,
    _delegate: Retained<QuarrySparkleDelegate>,
    auto_check_allowed: Arc<AtomicBool>,
    include_beta: Arc<AtomicBool>,
    has_unsaved_or_busy_work: Arc<AtomicBool>,
    relaunch_review_needed: Arc<AtomicBool>,
    relaunch_wakeup: Arc<dyn Fn() + Send + Sync>,
    pending_install_handler: PendingInstallHandler,
}

/// Inspects the running macOS bundle to check whether `Contents/Frameworks/Sparkle.framework`
/// is bundled alongside a valid `SUPublicEDKey` and `SUFeedURL` in `Info.plist`.
pub fn bundle_sparkle_framework_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    let framework = contents.join("Frameworks/Sparkle.framework");
    if !framework.is_dir() {
        return None;
    }
    let plist_path = contents.join("Info.plist");
    let xml = std::fs::read_to_string(&plist_path).ok()?;
    if !xml.contains("<key>SUPublicEDKey</key>") || !xml.contains("<key>SUFeedURL</key>") {
        return None;
    }
    Some(framework)
}

fn validated_feed_url_override() -> Option<String> {
    let url = std::env::var("QUARRY_UPDATE_FEED_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let allow_http = std::env::var("QUARRY_UPDATE_TEST_ALLOW_HTTP")
        .ok()
        .as_deref()
        == Some("1");
    validate_feed_url(&url, allow_http).ok()?;
    Some(url)
}

impl SparkleBridge {
    /// Dynamically loads `Sparkle.framework` and initializes `SPUStandardUpdaterController`
    /// with zero telemetry (`sendsSystemProfile = NO`, `userAgentString = "Quarry"`) and
    /// `automaticallyChecksForUpdates` synced to `auto_check`.
    ///
    /// Returns `Ok(None)` when running outside a Sparkle-enabled `.app` bundle (source/dev builds).
    pub fn try_initialize(
        auto_check: bool,
        include_beta: bool,
        relaunch_wakeup: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Option<Self>, String> {
        let Some(framework_path) = bundle_sparkle_framework_path() else {
            return Ok(None);
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return Err("Sparkle updater must be initialized on the main thread.".into());
        };
        let Some(path_str) = framework_path.to_str() else {
            return Err("Sparkle.framework path is not valid UTF-8.".into());
        };

        let bundle_path = NSString::from_str(path_str);
        let Some(bundle) = NSBundle::bundleWithPath(&bundle_path) else {
            return Err(format!(
                "Could not open Sparkle bundle at {}",
                framework_path.display()
            ));
        };
        // SAFETY: Loading a verified local framework bundle on the main thread.
        if !unsafe { bundle.load() } {
            return Err(format!(
                "Failed to load Sparkle.framework from {}",
                framework_path.display()
            ));
        }

        let Some(controller_cls) = AnyClass::get(c"SPUStandardUpdaterController") else {
            return Err(
                "SPUStandardUpdaterController class unavailable after loading Sparkle.".into(),
            );
        };

        let auto_check_allowed = Arc::new(AtomicBool::new(auto_check));
        let include_beta_flag = Arc::new(AtomicBool::new(include_beta));
        let has_unsaved_or_busy_work = Arc::new(AtomicBool::new(false));
        let relaunch_review_needed = Arc::new(AtomicBool::new(false));
        let pending_install_handler: PendingInstallHandler = Rc::new(RefCell::new(None));

        let delegate = QuarrySparkleDelegate::new(
            mtm,
            SparkleDelegateState {
                auto_check_allowed: Arc::clone(&auto_check_allowed),
                include_beta: Arc::clone(&include_beta_flag),
                has_unsaved_or_busy_work: Arc::clone(&has_unsaved_or_busy_work),
                relaunch_review_needed: Arc::clone(&relaunch_review_needed),
                relaunch_wakeup: Arc::clone(&relaunch_wakeup),
                feed_url_override: validated_feed_url_override(),
                pending_install_handler: Rc::clone(&pending_install_handler),
            },
        );

        let delegate_ptr: *const QuarrySparkleDelegate = Retained::as_ptr(&delegate);
        let null_user_driver: *const AnyObject = std::ptr::null();

        // SAFETY: `SPUStandardUpdaterController` exposes
        // `-initWithStartingUpdater:updaterDelegate:userDriverDelegate:` on the main thread.
        // We pass `startUpdater = NO` so we can enforce zero-telemetry and opt-in properties
        // before starting the updater.
        let controller_raw: *mut AnyObject = unsafe {
            let alloc: *mut AnyObject = msg_send![controller_cls, alloc];
            msg_send![
                alloc,
                initWithStartingUpdater: Bool::NO,
                updaterDelegate: delegate_ptr,
                userDriverDelegate: null_user_driver
            ]
        };
        let Some(controller_nn) = NonNull::new(controller_raw) else {
            return Err("Failed to initialize SPUStandardUpdaterController.".into());
        };
        // SAFETY: `initWithStartingUpdater:...` returns an owned +1 Objective-C object.
        let controller = unsafe { Retained::from_raw(controller_nn.as_ptr()) }
            .ok_or_else(|| "SPUStandardUpdaterController returned nil.".to_string())?;

        // SAFETY: `updater` is a non-null readonly property on `SPUStandardUpdaterController`.
        let updater_raw: *mut AnyObject = unsafe { msg_send![&*controller, updater] };
        let Some(updater_nn) = NonNull::new(updater_raw) else {
            return Err("SPUStandardUpdaterController returned a nil updater.".into());
        };
        // SAFETY: `retain` borrows the readonly property cleanly.
        let updater = unsafe { Retained::retain(updater_nn.as_ptr()) }
            .ok_or_else(|| "Could not retain SPUUpdater.".to_string())?;

        let ua = NSString::from_str("Quarry");
        // SAFETY: Setting documented boolean and NSString properties on `SPUUpdater` on main thread.
        unsafe {
            let _: () = msg_send![&*updater, setSendsSystemProfile: Bool::NO];
            let _: () = msg_send![&*updater, setAutomaticallyDownloadsUpdates: Bool::NO];
            let _: () =
                msg_send![&*updater, setAutomaticallyChecksForUpdates: Bool::new(auto_check)];
            let _: () = msg_send![&*updater, setUserAgentString: &*ua];
        }

        let mut start_error: *mut NSError = null_mut();
        // SAFETY: `-[SPUUpdater startUpdater:]` takes `NSError **`.
        let started: Bool = unsafe { msg_send![&*updater, startUpdater: &mut start_error] };
        if !started.as_bool() {
            let detail = if !start_error.is_null() {
                // SAFETY: `start_error` is a valid NSError written by Sparkle on failure.
                unsafe { (*start_error).localizedDescription().to_string() }
            } else {
                "unknown Sparkle initialization error".to_string()
            };
            return Err(format!("Could not start Sparkle updater: {detail}"));
        }

        Ok(Some(Self {
            controller,
            updater,
            _delegate: delegate,
            auto_check_allowed,
            include_beta: include_beta_flag,
            has_unsaved_or_busy_work,
            relaunch_review_needed,
            relaunch_wakeup,
            pending_install_handler,
        }))
    }

    pub fn sync_preferences(&self, auto_check: bool, include_beta: bool) {
        self.auto_check_allowed.store(auto_check, Ordering::SeqCst);
        self.include_beta.store(include_beta, Ordering::SeqCst);
        // SAFETY: Documented `SPUUpdater` property setters called on main thread.
        unsafe {
            let _: () = msg_send![&*self.updater, setSendsSystemProfile: Bool::NO];
            let _: () = msg_send![&*self.updater, setAutomaticallyDownloadsUpdates: Bool::NO];
            let _: () =
                msg_send![&*self.updater, setAutomaticallyChecksForUpdates: Bool::new(auto_check)];
        }
    }

    /// Starts an interactive Sparkle update check, or resumes a previously postponed update
    /// installation if the user had chosen "Keep Editing" earlier in this session.
    pub fn check_for_updates_interactive(&self) -> SparkleCheckOutcome {
        if self.pending_install_handler.borrow().is_some() {
            if self.has_unsaved_or_busy_work.load(Ordering::SeqCst) {
                self.relaunch_review_needed.store(true, Ordering::SeqCst);
                (self.relaunch_wakeup)();
                return SparkleCheckOutcome::ResumedUnsavedReview;
            }
            if let Some(block) = self.pending_install_handler.borrow_mut().take() {
                self.relaunch_review_needed.store(false, Ordering::SeqCst);
                block.call(());
                return SparkleCheckOutcome::InvokedDeferredInstall;
            }
        }
        let sender: *const AnyObject = std::ptr::null();
        // SAFETY: `-[SPUStandardUpdaterController checkForUpdates:]` is an IBAction taking nullable sender.
        unsafe {
            let _: () = msg_send![&*self.controller, checkForUpdates: sender];
        }
        SparkleCheckOutcome::StartedSparkleCheck
    }

    pub fn check_for_updates_in_background(&self) {
        if !self.auto_check_allowed.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: `-[SPUUpdater checkForUpdatesInBackground]` is safe on main thread once started.
        unsafe {
            let _: () = msg_send![&*self.updater, checkForUpdatesInBackground];
        }
    }

    pub fn set_has_unsaved_or_busy_work(&self, dirty_or_busy: bool) {
        self.has_unsaved_or_busy_work
            .store(dirty_or_busy, Ordering::SeqCst);
    }

    pub fn take_relaunch_review_needed(&self) -> bool {
        self.relaunch_review_needed.swap(false, Ordering::SeqCst)
    }

    /// Invokes Sparkle's postponed `installHandler` block after Quarry's unsaved-edit review
    /// finishes cleanly. Returns `true` if Sparkle took over termination/relaunch.
    pub fn invoke_pending_relaunch_install(&self) -> bool {
        if self.has_unsaved_or_busy_work.load(Ordering::SeqCst) {
            return false;
        }
        let handler = self.pending_install_handler.borrow_mut().take();
        if let Some(block) = handler {
            block.call(());
            true
        } else {
            false
        }
    }

    /// Defers a postponed relaunch when the user chooses "Keep Editing" during unsaved-edit
    /// review: keeps Sparkle's continuation alive so choosing "Check for Updates…" later can
    /// re-run unsaved-edit review and complete installation instead of stalling Sparkle's session.
    pub fn defer_pending_relaunch(&self) -> bool {
        self.relaunch_review_needed.store(false, Ordering::SeqCst);
        self.pending_install_handler.borrow().is_some()
    }
}
