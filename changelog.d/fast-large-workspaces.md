- trimtest is much faster on large repositories. It reads and parses each file once, on all cores, instead of once for
  every project that uses it. JavaScript workspaces with many packages and .NET solutions with many projects, where it
  could take more than 15 minutes, gain most. What it selects does not change.
