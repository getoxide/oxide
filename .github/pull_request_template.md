## Summary

<!-- What changes and why. -->

Closes #<!-- issue id -->

<!-- Base branch: `main`. See CONTRIBUTING.md. -->

## Details the docs did not answer

<!-- Details the docs did not answer and I had to decide: … (write "none" when none). -->

## Checklist

- [ ] The title is a Conventional Commit (`feat(scope): …`); squash makes it the `main` commit (checked by `pr-title`)
- [ ] `node tools/check.mjs` passes on my OS (or `node tools/check.mjs fast` for a small change), and CI's `gate` is green
- [ ] Tests added or updated
- [ ] Cross-platform parity (macOS, Linux, Windows) checked against `docs/platform-parity.md` (ADR-0031): no silent no-op stubs, OS-branching logic tested for all three OSes, and `node tools/check.mjs windows` run if platform contracts or `imp/windows/` changed
- [ ] Dependency, manifest or lockfile changes keep `cargo deny check bans licenses sources` passing
- [ ] Workflow or `tools/` changes: the change is made test-first in `tools/ci/policy.test.mjs` when it alters a pipeline decision
- [ ] Screenshots attached for UI changes
