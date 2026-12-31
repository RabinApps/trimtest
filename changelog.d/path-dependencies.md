- Two projects of one repository, where one is built from the other by a path (`core = { path = "../core" }`), are now linked for Python (uv, Poetry,
  Pipenv, requirements files), Rust, JavaScript (`file:`, `link:`), PHP (Composer `path` repositories), Ruby, Gradle, Swift, Elixir and Zig. Before, a change in `core` did not select the tests of the project that uses
  it, and said nothing when `core` had tests of its own. Such a change now runs every test of the projects built from it, directly or through another.
