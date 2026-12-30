- JavaScript and TypeScript: a constant that a file keeps to itself no longer selects the tests of everything that
  imports the file through `export *`. It must hold a plain value (a literal, a function, or an array, object, `Set` or
  `Map` of those); one that is computed by other code still counts for every importer.
- Where Vitest or ts-jest checks types, the same holds for a private constant, type or interface that is added or removed
  together with the functions that use it, when they use it only in their bodies and their return types are written out.
