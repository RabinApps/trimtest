- C and C++ projects built with Meson are supported: `trimtest` finds the tests in `meson.build`, follows their sources,
  linked libraries and `#include` lines, and runs the affected ones with `meson test`. Static tier only.
