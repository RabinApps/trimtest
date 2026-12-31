- In Go's own repository (`module std`), imports between the standard packages are followed. Before, a change in `strings` did not select the tests of
  packages that import it. As nearly every test there reaches code that starts processes, most changes now run the whole suite.
