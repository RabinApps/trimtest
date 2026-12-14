import 'package:acme_core/acme_core.dart';
import 'package:test/test.dart';

void main() {
  test('total adds tax', () => expect(total([100, 200], 0.1), 330));
  test('isFree', () => expect(isFree([]), isTrue));
}
