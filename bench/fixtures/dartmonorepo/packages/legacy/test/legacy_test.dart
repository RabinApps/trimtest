import 'package:acme_legacy/legacy.dart';
import 'package:test/test.dart';

void main() {
  test('legacy total', () => expect(legacyTotal([100, 100]), 240));
}
