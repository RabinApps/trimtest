import 'package:acme_data/acme_data.dart';
import 'package:test/test.dart';

void main() {
  test('cart due', () {
    final c = Cart()..add(100)..add(200);
    expect(c.due, 330);
  });
  test('empty cart is free', () => expect(Cart().due, 0));
}
