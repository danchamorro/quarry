# Quarry product requirements

Quarry serves people who need to inspect or repair delimited exports too large to fit in a spreadsheet or in memory. The desktop app on macOS and Linux supports interactive work. The CLI exposes engine operations for scripts and repeatable jobs.

## What the product must preserve

| Requirement | Consequence for users and contributors |
|---|---|
| Useful rows during progressive open | Show the first viewport from a bounded read. Index in the background and make the usable row range and completion state visible. |
| Predictable resource use | Bound memory for parsing, indexing, filtering, and transforms. Spill to disk when needed, check the available space, and support cancellation. |
| File integrity | Preserve quoting, encoding, and untouched data. Stage writes, detect source changes before replacement, and offer a separate output when the original cannot be edited safely. |
| Deliberate handling of uncertain input | Expose format controls. Distinguish speculative section boundaries from verified ones, and let users review malformed records before writing a recovery copy. |
| Consistent desktop and CLI semantics | Keep parsing, comparison, filtering, and transformations in shared Rust code. Keep document state and desktop commands in the workbench. |
| Accessible desktop interaction | Support keyboard navigation, platform shortcuts, labeled controls, and legible selections on macOS and Linux. Use the active theme throughout the workbench. |
| Local operation | Keep processing, scratch storage, and optional index caching on the user's machine. All features are available in source builds under MIT or Apache-2.0. |

## Scope and acceptance

The product focuses on tabular text. Spreadsheet formula recalculation, remote database connections, and collaborative cloud editing are outside the v1.0 scope.

Use the [user guide](USER_GUIDE.md) for implemented workflows and the [changelog](../CHANGELOG.md) for when they landed. Proposed work is tracked in [GitHub Issues](https://github.com/danchamorro/quarry/issues). Performance and platform targets have individual acceptance criteria and evidence in the [claim ledger](V1_CLAIM_LEDGER.md).
