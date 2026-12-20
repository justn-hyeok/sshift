# sshift

The Rust CLI in `rust/` supports Herdr and standalone use. The Python package in `sshift/` provides a separate standalone implementation. Both install the same command. Test them in isolated environments.

- Preserve remote bytes and direct execution by default. A user must opt in before typed input can appear locally. Never include credentials, private paths or raw sessions in logs or test data.
- Run `python3 -m unittest discover` after installing `requirements.txt`. See `rust/AGENTS.md` for native checks. Exercise both clients when changing shared behavior.
- Use the project version for the Python metadata, Rust manifest and lockfile, documentation links and release tag. Check archive contents and SHA-256 after packaging.
- Keep generated dependencies, build output and local settings out of commits.
- Lead Apple silicon installation instructions and release notes with `brew install justn-hyeok/tap/sshift`. Publish the CLI archive and matching SHA-256, then verify the homebrew-tap sync and installed version. Keep manual downloads available.
