- Vitest recordings with `typecheck` on: a test is now selected for the code it ran. What only the type checker can
  notice, such as a changed type, selects one type-checked test for each affected Vitest project instead of every test,
  because Vitest checks the whole project whichever test starts it. Record again to get the full effect.
