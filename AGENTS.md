# Project Z library maintenance

Use main as the only ongoing development branch. Preserve unrelated changes; use a detached worktree when a checkout is busy. Push reviewed changes in small normal fast-forward commits, then continue the required local verification. Do not create routine feature branches or pull requests.

Keep protocol types independent of application identity, transport and GUI frameworks. Host authorization and native side effects stay in the application. Preserve bounded memory, explicit generation checks, lossless cursors and uncertain command outcomes; never automatically replay a command after disconnect.

Internal Project Z dependencies use canonical https://github.com/<owner>/<repo>.git and current default-branch source, without a version, tag or rev selector. Preserve same-repository path dependencies. Propagate foundational changes to every registered direct and indirect consumer and update Project Z's generated catalog and source pins.

Run formatting, cargo test --all-targets and cargo clippy --all-targets -- -D warnings locally. When using the shared Project Z target, hold its outer owner lock once for the whole Cargo batch. Do not trigger ordinary CI as a substitute. Keep generated binaries and acceptance artifacts out of Git; retain source and text evidence.
