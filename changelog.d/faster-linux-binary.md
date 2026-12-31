- The Linux binaries from npm, PyPI, Homebrew, `install.sh` and the GitHub release read large repositories up to about four times faster. They are static
  musl builds, and musl's memory allocator slows down when files are read on several threads. They now use mimalloc.
