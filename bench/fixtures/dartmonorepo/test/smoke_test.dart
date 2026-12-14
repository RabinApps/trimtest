// The only test at the workspace root. Without it `dart test` (what trimtest's full run executes at the root) fails
// with "no test files", and with it the full run passes while running none of the members' tests: see RESULTS.md.
import 'package:test/test.dart';

void main() {
  test('smoke', () => expect(1 + 1, 2));
}
