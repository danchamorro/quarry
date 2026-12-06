// Exact Quarry Query Bar grammar parser + linear-time Thompson NFA regex engine.
// Mirrors docs/USER_GUIDE.md ("Exact grammar" & "Case matching"):
//   - Text operators: ==, !=, CONTAINS, =~ (double-quoted strings; =~ also accepts /pattern/)
//   - Numeric operators: >, >=, <, <=, BETWEEN lower AND upper (unquoted numbers)
//   - Case-sensitive by default (matches generated `quarry filter --where` CLI command)
//   - Rejects parentheses, NOT, cross-column OR, != inside OR, and unrepresentable same-column AND
//     (e.g. `total_usd > 1 AND total_usd < 5`), while folding inclusive `>=` + `<=` pairs into BETWEEN.
//   - Uses a Thompson NFA for =~ so visitor-typed regexes always run in linear time (no ReDoS).

const TWO_CHAR_OPS = ["==", "!=", ">=", "<=", "=~"];
const MAX_REGEX_LEN = 120;
const MAX_NFA_STATES = 512;

// ---------------------------------------------------------------------------
// Linear-time Thompson NFA regex engine (subset: literals, ., ^, $, \d\D\w\W\s\S,
// character classes [...]/[^...], grouping (...), alternation |, *, +, ?)
// ---------------------------------------------------------------------------
function makeCharMatcher(kind, data) {
  switch (kind) {
    case "any":
      return (ch) => ch !== "\n";
    case "lit":
      return (ch) => ch === data;
    case "esc":
      if (data === "d") return (ch) => ch >= "0" && ch <= "9";
      if (data === "D") return (ch) => !(ch >= "0" && ch <= "9");
      if (data === "w") return (ch) => /[A-Za-z0-9_]/.test(ch);
      if (data === "W") return (ch) => !/[A-Za-z0-9_]/.test(ch);
      if (data === "s") return (ch) => /\s/.test(ch);
      if (data === "S") return (ch) => !/\s/.test(ch);
      return (ch) => ch === data;
    case "class": {
      const { negated, items } = data;
      return (ch) => {
        const hit = items.some((fn) => fn(ch));
        return negated ? !hit : hit;
      };
    }
    default:
      return () => false;
  }
}

function compileLinearRegex(pattern) {
  if (!pattern) {
    throw new Error("Regex pattern cannot be empty.");
  }
  if (pattern.length > MAX_REGEX_LEN) {
    throw new Error(`Regex pattern exceeds the ${MAX_REGEX_LEN}-character demo limit.`);
  }

  let i = 0;
  const n = pattern.length;
  const states = [];

  function addState(s) {
    if (states.length >= MAX_NFA_STATES) {
      throw new Error("Regex pattern exceeds demo complexity limit.");
    }
    const id = states.length;
    states.push(s);
    return id;
  }

  function patch(list, target) {
    for (const ref of list) {
      states[ref.id][ref.field] = target;
    }
  }

  function decodeClassEscape(esc) {
    if (esc === "n") return "\n";
    if (esc === "t") return "\t";
    if (esc === "r") return "\r";
    if (/^[A-Za-z0-9]$/.test(esc)) {
      throw new Error(`Unsupported regex escape "\\${esc}" in character class in the browser demo.`);
    }
    return esc;
  }

  function parseClass() {
    i += 1; // consume '['
    let negated = false;
    if (i < n && pattern[i] === "^") {
      negated = true;
      i += 1;
    }
    const items = [];
    let closed = false;
    while (i < n) {
      if (pattern[i] === "]" && items.length > 0) {
        i += 1;
        closed = true;
        break;
      }
      let startChar = null;
      if (pattern[i] === "\\") {
        if (i + 1 >= n) throw new Error("Trailing backslash in character class [...] in regex.");
        const esc = pattern[i + 1];
        i += 2;
        if ("dDwWsS".includes(esc)) {
          if (i + 1 < n && pattern[i] === "-" && pattern[i + 1] !== "]") {
            throw new Error(`Cannot use character class "\\${esc}" as a range endpoint in regex.`);
          }
          items.push(makeCharMatcher("esc", esc));
          continue;
        }
        startChar = decodeClassEscape(esc);
      } else {
        if (pattern[i] === "[") {
          throw new Error(
            "Nested or POSIX character classes (e.g. [[:alpha:]]) are not supported in the browser demo regex engine; escape literal '[' as '\\['."
          );
        }
        const pair = pattern.slice(i, i + 2);
        if (pair === "&&" || pair === "--" || pair === "~~") {
          throw new Error(
            `Character class set operator "${pair}" is not supported in the browser demo regex engine.`
          );
        }
        startChar = pattern[i];
        i += 1;
      }
      if (i + 1 < n && pattern[i] === "-" && pattern[i + 1] !== "]") {
        if (pattern[i + 1] === "-") {
          throw new Error(
            'Character class set operator "--" is not supported in the browser demo regex engine.'
          );
        }
        i += 1; // consume '-'
        let endChar;
        if (pattern[i] === "\\") {
          if (i + 1 >= n) throw new Error("Trailing backslash in character class [...] in regex.");
          const esc = pattern[i + 1];
          i += 2;
          if ("dDwWsS".includes(esc)) {
            throw new Error(`Cannot use character class "\\${esc}" as a range endpoint in regex.`);
          }
          endChar = decodeClassEscape(esc);
        } else {
          if (pattern[i] === "[") {
            throw new Error(
              "Nested or POSIX character classes (e.g. [[:alpha:]]) are not supported in the browser demo regex engine; escape literal '[' as '\\['."
            );
          }
          endChar = pattern[i];
          i += 1;
        }
        if (endChar.charCodeAt(0) < startChar.charCodeAt(0)) {
          throw new Error(`Invalid character range "${startChar}-${endChar}" in regex.`);
        }
        const lo = startChar.charCodeAt(0);
        const hi = endChar.charCodeAt(0);
        items.push((ch) => {
          const code = ch.charCodeAt(0);
          return code >= lo && code <= hi;
        });
      } else {
        const lit = startChar;
        items.push((ch) => ch === lit);
      }
    }
    if (!closed) {
      throw new Error("Unterminated character class [...] in regex.");
    }
    return makeCharMatcher("class", { negated, items });
  }

  function parseAtom() {
    if (i >= n) return null;
    const ch = pattern[i];
    if (ch === ")" || ch === "|") return null;
    if (ch === "*" || ch === "+" || ch === "?") {
      throw new Error(`Unexpected quantifier "${ch}" at regex position ${i + 1}.`);
    }
    if (ch === "(") {
      i += 1;
      if (i < n && pattern[i] === "?") {
        if (pattern.slice(i, i + 2) === "?:") {
          i += 2;
        } else {
          throw new Error("Lookarounds and inline flags are not supported in the browser demo regex engine.");
        }
      }
      const sub = parseAlternation();
      if (i >= n || pattern[i] !== ")") {
        throw new Error("Unclosed group '(' in regex.");
      }
      i += 1;
      return sub;
    }
    if (ch === "^") {
      i += 1;
      const id = addState({ type: "anchorStart", out: -1 });
      return { start: id, outs: [{ id, field: "out" }] };
    }
    if (ch === "$") {
      i += 1;
      const id = addState({ type: "anchorEnd", out: -1 });
      return { start: id, outs: [{ id, field: "out" }] };
    }
    if (ch === ".") {
      i += 1;
      const id = addState({ type: "char", match: makeCharMatcher("any"), out: -1 });
      return { start: id, outs: [{ id, field: "out" }] };
    }
    if (ch === "[") {
      const match = parseClass();
      const id = addState({ type: "char", match, out: -1 });
      return { start: id, outs: [{ id, field: "out" }] };
    }
    if (ch === "\\") {
      if (i + 1 >= n) throw new Error("Trailing backslash in regex.");
      const next = pattern[i + 1];
      if (next >= "1" && next <= "9") {
        throw new Error("Backreferences are not supported in linear-time regexes.");
      }
      i += 2;
      if (next === "b") {
        const id = addState({ type: "anchorWord", out: -1 });
        return { start: id, outs: [{ id, field: "out" }] };
      }
      if (next === "B") {
        const id = addState({ type: "anchorNonWord", out: -1 });
        return { start: id, outs: [{ id, field: "out" }] };
      }
      if (next === "A") {
        const id = addState({ type: "anchorStart", out: -1 });
        return { start: id, outs: [{ id, field: "out" }] };
      }
      if (next === "z") {
        const id = addState({ type: "anchorEnd", out: -1 });
        return { start: id, outs: [{ id, field: "out" }] };
      }
      if ("dDwWsS".includes(next)) {
        const id = addState({ type: "char", match: makeCharMatcher("esc", next), out: -1 });
        return { start: id, outs: [{ id, field: "out" }] };
      }
      if (next === "n" || next === "t" || next === "r") {
        const decoded = next === "n" ? "\n" : next === "t" ? "\t" : "\r";
        const id = addState({ type: "char", match: makeCharMatcher("lit", decoded), out: -1 });
        return { start: id, outs: [{ id, field: "out" }] };
      }
      if (/^[A-Za-z0-9]$/.test(next)) {
        throw new Error(`Unsupported regex escape "\\${next}" in the browser demo regex engine.`);
      }
      const id = addState({ type: "char", match: makeCharMatcher("lit", next), out: -1 });
      return { start: id, outs: [{ id, field: "out" }] };
    }
    if (ch === "{") {
      throw new Error("Curly-brace quantifiers {m,n} are not supported in the demo regex engine; use *, +, or ?.");
    }
    i += 1;
    const id = addState({ type: "char", match: makeCharMatcher("lit", ch), out: -1 });
    return { start: id, outs: [{ id, field: "out" }] };
  }

  function parseFactor() {
    const atom = parseAtom();
    if (!atom) return null;
    let frag = atom;
    while (i < n && (pattern[i] === "*" || pattern[i] === "+" || pattern[i] === "?")) {
      const q = pattern[i];
      i += 1;
      // Consume optional lazy modifier '?' (does not affect boolean match result)
      if (i < n && pattern[i] === "?") i += 1;
      if (q === "?") {
        const split = addState({ type: "split", out: frag.start, out1: -1 });
        frag = { start: split, outs: [...frag.outs, { id: split, field: "out1" }] };
      } else if (q === "*") {
        const split = addState({ type: "split", out: frag.start, out1: -1 });
        patch(frag.outs, split);
        frag = { start: split, outs: [{ id: split, field: "out1" }] };
      } else if (q === "+") {
        const split = addState({ type: "split", out: frag.start, out1: -1 });
        patch(frag.outs, split);
        frag = { start: frag.start, outs: [{ id: split, field: "out1" }] };
      }
    }
    return frag;
  }

  function parseConcat() {
    let frag = null;
    while (i < n && pattern[i] !== ")" && pattern[i] !== "|") {
      const next = parseFactor();
      if (!next) break;
      if (!frag) {
        frag = next;
      } else {
        patch(frag.outs, next.start);
        frag = { start: frag.start, outs: next.outs };
      }
    }
    if (!frag) {
      const eps = addState({ type: "eps", out: -1 });
      return { start: eps, outs: [{ id: eps, field: "out" }] };
    }
    return frag;
  }

  function parseAlternation() {
    let frag = parseConcat();
    while (i < n && pattern[i] === "|") {
      i += 1;
      const right = parseConcat();
      const split = addState({ type: "split", out: frag.start, out1: right.start });
      frag = { start: split, outs: [...frag.outs, ...right.outs] };
    }
    return frag;
  }

  const root = parseAlternation();
  if (i < n) {
    throw new Error(`Unexpected "${pattern[i]}" at regex position ${i + 1}.`);
  }
  const matchState = addState({ type: "match" });
  patch(root.outs, matchState);

  function isWordChar(ch) {
    return ch !== undefined && /[A-Za-z0-9_]/.test(ch);
  }

  function addClosure(set, stateId, pos, text, visited) {
    if (stateId < 0 || visited.has(stateId)) return;
    visited.add(stateId);
    const st = states[stateId];
    if (st.type === "eps") {
      addClosure(set, st.out, pos, text, visited);
    } else if (st.type === "split") {
      addClosure(set, st.out, pos, text, visited);
      addClosure(set, st.out1, pos, text, visited);
    } else if (st.type === "anchorStart") {
      if (pos === 0) addClosure(set, st.out, pos, text, visited);
    } else if (st.type === "anchorEnd") {
      if (pos === text.length) addClosure(set, st.out, pos, text, visited);
    } else if (st.type === "anchorWord") {
      if (isWordChar(text[pos - 1]) !== isWordChar(text[pos])) {
        addClosure(set, st.out, pos, text, visited);
      }
    } else if (st.type === "anchorNonWord") {
      if (isWordChar(text[pos - 1]) === isWordChar(text[pos])) {
        addClosure(set, st.out, pos, text, visited);
      }
    } else {
      set.add(stateId);
    }
  }

  return function testLinear(text) {
    const len = text.length;
    // Unanchored search: seed root at every position so ^ only matches at 0 and unanchored patterns match anywhere
    let current = new Set();
    for (let pos = 0; pos <= len; pos += 1) {
      const visited = new Set();
      addClosure(current, root.start, pos, text, visited);
      if (current.has(matchState)) return true;
      if (pos === len) break;

      const ch = text[pos];
      const next = new Set();
      const nextVisited = new Set();
      for (const sid of current) {
        const st = states[sid];
        if (st.type === "char" && st.match(ch)) {
          addClosure(next, st.out, pos + 1, text, nextVisited);
        }
      }
      current = next;
    }
    return current.has(matchState);
  };
}

// ---------------------------------------------------------------------------
// Tokenizer & Quarry Grammar Compiler
// ---------------------------------------------------------------------------
function tokenize(input) {
  const tokens = [];
  let i = 0;
  const n = input.length;

  while (i < n) {
    const ch = input[i];
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (ch === "(" || ch === ")") {
      throw new Error(
        "Quarry's Query Bar does not use parentheses; combine rules on the same column with OR and different columns with AND."
      );
    }
    const two = input.slice(i, i + 2);
    if (TWO_CHAR_OPS.includes(two)) {
      tokens.push({ type: "op", value: two });
      i += 2;
      continue;
    }
    if (ch === ">" || ch === "<") {
      tokens.push({ type: "op", value: ch });
      i += 1;
      continue;
    }
    if (ch === '"') {
      let j = i + 1;
      let str = "";
      let closed = false;
      while (j < n) {
        if (input[j] === "\\") {
          if (j + 1 >= n) {
            throw new Error("Unterminated escape sequence in quoted string.");
          }
          const esc = input[j + 1];
          if (esc === '"') {
            str += '"';
            j += 2;
          } else if (esc === "\\") {
            str += "\\";
            j += 2;
          } else if (esc === "n") {
            str += "\n";
            j += 2;
          } else if (esc === "r") {
            str += "\r";
            j += 2;
          } else if (esc === "t") {
            str += "\t";
            j += 2;
          } else if (esc === "x") {
            const hex = input.slice(j + 2, j + 4);
            if (!/^[0-9A-Fa-f]{2}$/.test(hex)) {
              throw new Error(`Invalid hex escape "\\x${hex}" in quoted string; expected two hex digits.`);
            }
            str += String.fromCharCode(parseInt(hex, 16));
            j += 4;
          } else {
            throw new Error(
              `Unsupported string escape "\\${esc}"; allowed escapes are \\", \\\\, \\n, \\r, \\t, and \\xHH (use /.../ for raw regex literals).`
            );
          }
          continue;
        }
        if (input[j] === '"') {
          closed = true;
          j += 1;
          break;
        }
        str += input[j];
        j += 1;
      }
      if (!closed) {
        throw new Error("Unterminated double-quoted string.");
      }
      tokens.push({ type: "string", value: str });
      i = j;
      continue;
    }
    if (ch === "[") {
      let j = i + 1;
      let name = "";
      let closed = false;
      while (j < n) {
        if (input[j] === "]") {
          if (j + 1 < n && input[j + 1] === "]") {
            name += "]";
            j += 2;
            continue;
          }
          closed = true;
          j += 1;
          break;
        }
        name += input[j];
        j += 1;
      }
      if (!closed) {
        throw new Error("Unterminated bracketed column reference '[...]'.");
      }
      if (!name) {
        throw new Error("Empty bracketed column reference '[]'.");
      }
      tokens.push({ type: "ident", value: name });
      i = j;
      continue;
    }
    if (ch === "#") {
      const idxMatch = input.slice(i).match(/^#([0-9]+)/);
      if (!idxMatch) {
        throw new Error(`Expected 1-based column index after '#' at position ${i + 1} (e.g. #3).`);
      }
      tokens.push({ type: "colIndex", value: Number(idxMatch[1]), raw: idxMatch[0] });
      i += idxMatch[0].length;
      continue;
    }
    if (ch === "/") {
      let j = i + 1;
      let pat = "";
      let closed = false;
      while (j < n) {
        if (input[j] === "\\" && j + 1 < n) {
          pat += input[j] + input[j + 1];
          j += 2;
          continue;
        }
        if (input[j] === "/") {
          closed = true;
          j += 1;
          break;
        }
        pat += input[j];
        j += 1;
      }
      if (!closed) {
        throw new Error("Unterminated /regex/ literal.");
      }
      tokens.push({ type: "regex", value: pat });
      i = j;
      continue;
    }
    const numMatch = input.slice(i).match(/^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?(?=\s|$)/);
    if (numMatch) {
      tokens.push({ type: "number", value: numMatch[0] });
      i += numMatch[0].length;
      continue;
    }
    const identMatch = input.slice(i).match(/^[A-Za-z_][A-Za-z0-9_]*/);
    if (identMatch) {
      const word = identMatch[0];
      const upper = word.toUpperCase();
      if (upper === "AND" || upper === "OR") {
        tokens.push({ type: "logic", value: upper });
      } else if (upper === "NOT") {
        throw new Error('Quarry does not support NOT; use != instead (e.g. status != "Delayed").');
      } else if (upper === "CONTAINS" || upper === "BETWEEN") {
        tokens.push({ type: "op", value: upper });
      } else {
        tokens.push({ type: "ident", value: word });
      }
      i += word.length;
      continue;
    }
    throw new Error(`Unexpected character "${ch}" at position ${i + 1}.`);
  }

  return tokens;
}

const EXACT_DEC_RE = /^([+-]?)(?:(\d+)(?:\.(\d*))?|\.(\d+))(?:[eE]([+-]?\d+))?$/;

function parseExactDecimal(raw) {
  const m = EXACT_DEC_RE.exec(raw);
  if (!m) return null;
  const signStr = m[1];
  const intPart = m[2] ?? "";
  const fracPart = m[3] ?? m[4] ?? "";
  const expStr = m[5];

  const combined = intPart + fracPart;
  let firstNonZero = 0;
  while (firstNonZero < combined.length && combined[firstNonZero] === "0") {
    firstNonZero += 1;
  }
  if (firstNonZero === combined.length) {
    return { sign: 0, exp: 0n, digits: "0" };
  }
  let lastNonZero = combined.length - 1;
  while (lastNonZero > firstNonZero && combined[lastNonZero] === "0") {
    lastNonZero -= 1;
  }

  let expOffset = 0n;
  if (expStr) {
    try {
      expOffset = BigInt(expStr);
    } catch {
      return null;
    }
  }
  const exp = BigInt(intPart.length - firstNonZero - 1) + expOffset;
  return {
    sign: signStr === "-" ? -1 : 1,
    exp,
    digits: combined.slice(firstNonZero, lastNonZero + 1),
  };
}

function compareExactDecimals(a, b) {
  if (a.sign !== b.sign) return a.sign < b.sign ? -1 : 1;
  if (a.sign === 0) return 0;
  let mag = 0;
  if (a.exp !== b.exp) {
    mag = a.exp < b.exp ? -1 : 1;
  } else if (a.digits !== b.digits) {
    mag = a.digits < b.digits ? -1 : 1;
  }
  return a.sign === 1 ? mag : -mag;
}

function buildClausePredicate(col, op, valTok, upperTok = null) {
  const rhs = valTok.value;

  if (op === "=~") {
    if (valTok.type !== "string" && valTok.type !== "regex") {
      throw new Error('Expected a quoted string or /pattern/ after =~ (e.g. status =~ "^(Delayed|Scheduled)$").');
    }
    const testFn = compileLinearRegex(rhs);
    return (row) => testFn(String(row[col] ?? ""));
  }

  if (op === "CONTAINS") {
    if (valTok.type !== "string") {
      throw new Error('Expected a quoted string after CONTAINS (e.g. carrier CONTAINS "Rail").');
    }
    // Case-sensitive by default to match generated `quarry filter --where` CLI command
    return (row) => String(row[col] ?? "").includes(rhs);
  }

  if (op === "==" || op === "!=") {
    if (valTok.type !== "string") {
      throw new Error(`Text operator ${op} requires a quoted string (e.g. ${col} ${op} "${rhs}").`);
    }
    const wantEqual = op === "==";
    return (row) => {
      const cell = String(row[col] ?? "");
      const match = cell === rhs;
      return wantEqual ? match : !match;
    };
  }

  if (op === "BETWEEN") {
    if (valTok.type !== "number" || !upperTok || upperTok.type !== "number") {
      throw new Error(`BETWEEN expects unquoted numeric bounds (e.g. ${col} BETWEEN 1000 AND 20000).`);
    }
    const lo = parseExactDecimal(valTok.value);
    const hi = parseExactDecimal(upperTok.value);
    if (!lo || !hi) {
      throw new Error(`Expected numeric bounds for ${col} BETWEEN.`);
    }
    if (compareExactDecimals(lo, hi) > 0) {
      throw new Error(`BETWEEN lower bound (${valTok.value}) must be <= upper bound (${upperTok.value}).`);
    }
    return (row) => {
      const raw = String(row[col] ?? "").trim();
      if (!raw || raw === "NULL") return false;
      const cellDec = parseExactDecimal(raw);
      return Boolean(cellDec && compareExactDecimals(cellDec, lo) >= 0 && compareExactDecimals(cellDec, hi) <= 0);
    };
  }

  // Exact decimal ordering comparison (>, >=, <, <=) — zero IEEE-754 float64 rounding
  if (valTok.type !== "number") {
    throw new Error(`Numeric operator ${op} expects an unquoted number (e.g. ${col} ${op} 10000).`);
  }
  const rhsDec = parseExactDecimal(rhs);
  if (!rhsDec) {
    throw new Error(`Expected a number after ${op}, got "${rhs}".`);
  }
  return (row) => {
    const raw = String(row[col] ?? "").trim();
    if (!raw || raw === "NULL") return false;
    const cellDec = parseExactDecimal(raw);
    if (!cellDec) return false;
    const cmp = compareExactDecimals(cellDec, rhsDec);
    if (op === ">") return cmp > 0;
    if (op === ">=") return cmp >= 0;
    if (op === "<") return cmp < 0;
    if (op === "<=") return cmp <= 0;
    return false;
  };
}

export function compileQuery(expr, validColumns) {
  const trimmed = expr.trim();
  if (!trimmed) {
    return { predicate: () => true, error: null };
  }

  let tokens;
  try {
    tokens = tokenize(trimmed);
  } catch (err) {
    return { predicate: null, error: err.message };
  }

  const colSet = new Set(validColumns);
  let pos = 0;

  function peek() {
    return tokens[pos] || null;
  }

  function consume() {
    return tokens[pos++] || null;
  }

  function parseClause() {
    const tok = peek();
    if (!tok) {
      throw new Error("Expected a column name.");
    }
    let col;
    if (tok.type === "ident") {
      col = consume().value;
      if (!colSet.has(col)) {
        throw new Error(`Unknown column "${col}". Try: ${validColumns.slice(0, 5).join(", ")}.`);
      }
    } else if (tok.type === "colIndex") {
      const idxTok = consume();
      if (!Number.isInteger(idxTok.value) || idxTok.value < 1 || idxTok.value > validColumns.length) {
        throw new Error(`Column index ${idxTok.raw} is out of range (1..${validColumns.length}).`);
      }
      col = validColumns[idxTok.value - 1];
    } else {
      throw new Error(`Expected a column name, got "${tok.value}".`);
    }
    const opTok = consume();
    if (!opTok || opTok.type !== "op") {
      throw new Error(`Expected an operator (==, !=, >=, <=, BETWEEN, CONTAINS, =~) after "${col}".`);
    }
    if (opTok.value === "BETWEEN") {
      const loTok = consume();
      const andTok = consume();
      const hiTok = consume();
      if (!loTok || !andTok || andTok.type !== "logic" || andTok.value !== "AND" || !hiTok) {
        throw new Error(`BETWEEN syntax is "${col} BETWEEN <min> AND <max>".`);
      }
      return {
        col,
        op: "BETWEEN",
        valTok: loTok,
        upperTok: hiTok,
        fn: buildClausePredicate(col, "BETWEEN", loTok, hiTok),
      };
    }
    const valTok = consume();
    if (!valTok || (valTok.type !== "string" && valTok.type !== "number" && valTok.type !== "regex")) {
      if (opTok.value === "==" || opTok.value === "!=" || opTok.value === "CONTAINS" || opTok.value === "=~") {
        throw new Error(`Expected a quoted string after ${opTok.value}.`);
      }
      throw new Error(`Expected a number after ${opTok.value}.`);
    }
    return {
      col,
      op: opTok.value,
      valTok,
      fn: buildClausePredicate(col, opTok.value, valTok),
    };
  }

  try {
    // Quarry grammar (docs/USER_GUIDE.md):
    //   - AND-separated per-column groups.
    //   - OR is allowed ONLY between inclusion rules on the same column (never != inside OR, never cross-column OR).
    //   - Same-column AND is only valid for != exclusions or an inclusive range pair (>= lo AND <= hi, folded to BETWEEN).
    const first = parseClause();
    let prevCol = first.col;
    let currentOrGroup = [first];
    const groups = [currentOrGroup];

    while (peek()) {
      const logic = consume();
      if (logic.type !== "logic") {
        throw new Error(`Expected AND or OR, got "${logic.value}".`);
      }
      const next = parseClause();
      if (logic.value === "OR") {
        if (next.col !== prevCol) {
          throw new Error(
            "Quarry joins different columns with AND; use OR between rules on the same column."
          );
        }
        if (currentOrGroup.some((c) => c.op === "!=") || next.op === "!=") {
          throw new Error('Quarry rejects != inside OR; combine exclusions with AND (e.g. status != "Delayed").');
        }
        currentOrGroup.push(next);
      } else {
        currentOrGroup = [next];
        groups.push(currentOrGroup);
      }
      prevCol = next.col;
    }

    // Validate same-column AND constraints across groups (mirrors Quarry's exact grammar)
    const inclusionByCol = new Map();
    for (const group of groups) {
      const col = group[0].col;
      const isExclusion = group.length === 1 && group[0].op === "!=";
      if (isExclusion) continue;

      const existing = inclusionByCol.get(col);
      if (!existing) {
        inclusionByCol.set(col, group);
        continue;
      }

      // Quarry folds an inclusive >= / <= pair on the same column into BETWEEN
      if (existing.length === 1 && group.length === 1) {
        const a = existing[0];
        const b = group[0];
        const isInclusivePair =
          (a.op === ">=" && b.op === "<=") || (a.op === "<=" && b.op === ">=");
        if (isInclusivePair) {
          const loTok = a.op === ">=" ? a.valTok : b.valTok;
          const hiTok = a.op === "<=" ? a.valTok : b.valTok;
          const loDec = parseExactDecimal(loTok.value);
          const hiDec = parseExactDecimal(hiTok.value);
          if (loDec && hiDec && compareExactDecimals(loDec, hiDec) > 0) {
            throw new Error(`Range lower bound (${loTok.value}) must be <= upper bound (${hiTok.value}).`);
          }
          // Mark folded so a third rule on this column is still rejected
          inclusionByCol.set(col, [{ col, op: "BETWEEN" }]);
          continue;
        }
      }

      throw new Error(
        `Quarry does not combine multiple rules on "${col}" with AND; use "${col} BETWEEN <min> AND <max>" for numeric ranges or OR for alternative matches.`
      );
    }

    const predicate = (row) =>
      groups.every((orGroup) => orGroup.some((clause) => clause.fn(row)));

    return { predicate, error: null };
  } catch (err) {
    return { predicate: null, error: err.message };
  }
}
