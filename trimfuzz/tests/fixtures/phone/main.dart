import 'package:flutter/material.dart';

void main() => runApp(const MaterialApp(home: Shop()));

/// A shop with two bugs. Paying for an empty cart is an error that Flutter catches, and sending nothing one that nobody
/// does, because it happens after the tap is over.
class Shop extends StatefulWidget {
  const Shop({super.key});

  @override
  State<Shop> createState() => _ShopState();
}

class _ShopState extends State<Shop> {
  final List<int> _cart = [];
  int _paid = 0;

  void _add() => setState(() => _cart.add(3));

  void _pay() {
    if (_cart.isEmpty) throw StateError('nothing to pay for');
    setState(() {
      _cart.removeLast();
      _paid++;
    });
  }

  Future<void> _send() async {
    await Future<void>.delayed(const Duration(milliseconds: 10));
    if (_paid == 0) throw StateError('nothing to send');
    setState(() => _paid = 0);
  }

  /// On Linux one of them is an `InkWell`, which does not say whether it is enabled.
  Widget _button(String label, VoidCallback action) => Expanded(
    child: SizedBox.expand(
      child: label == 'Send' && Theme.of(context).platform == TargetPlatform.linux
          ? InkWell(onTap: action, child: Text(label))
          : TextButton(onPressed: action, child: Text(label)),
    ),
  );

  @override
  Widget build(BuildContext context) => Scaffold(
    body: SafeArea(
      child: Column(
        children: [
          _button('Add', _add),
          _button('Pay', _pay),
          _button('Send', _send),
        ],
      ),
    ),
  );
}
