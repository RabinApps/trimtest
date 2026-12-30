- JavaScript and TypeScript: a constant that a file keeps to itself no longer selects the tests of everything that
  imports the file through `export *`. It must hold a plain value (a literal, a function, or an array, object, `Set` or
  `Map` of those); one that is computed by other code still counts for every importer.
