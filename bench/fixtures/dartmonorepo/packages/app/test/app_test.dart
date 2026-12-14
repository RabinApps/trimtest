import 'package:acme_app/acme_app.dart';
import 'package:test/test.dart';

void main() {
  test('receipt', () => expect(receipt([100, 200]), '2 item(s): 330'));
}
