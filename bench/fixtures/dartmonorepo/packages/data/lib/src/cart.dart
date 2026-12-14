// A path dependency inside the workspace: acme_core is a sibling package, not a pub.dev one.
import 'package:acme_core/acme_core.dart';

class Cart {
  final List<int> lines = [];
  void add(int cents) => lines.add(cents);
  int get due => isFree(lines) ? 0 : total(lines, 0.1);
}
