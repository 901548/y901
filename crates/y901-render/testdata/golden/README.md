# Golden contract files

These files pin observable geometry and pixel contracts for `y901-render`.
They are plain text so every change is reviewable in a normal diff.

Golden files are **never** rewritten automatically by the test suite or CI.
When a contract intentionally changes:

1. Inspect the failing test and verify the new behavior matches the documented
   contract.
2. Update only the affected golden file in the same change.
3. Include the reasoning in the change description or review notes.

The `golden_contracts` integration test reads these files with `include_str!`.
