- `select` no longer walks the whole project again for each file that reads a changed one. In large repositories where
  hundreds of tests read the same directory, choosing the tests could take more than 10 minutes. `reasons` now names one
  chain per changed file that was read, not one for every file that read it. Which tests are selected does not change.
