// Two packages away from acme_core: app -> data -> core (a transitive path dependency).
import 'package:acme_core/acme_core.dart' show items;
import 'package:acme_data/acme_data.dart';

String receipt(List<int> cents) {
  final c = Cart();
  cents.forEach(c.add);
  return '${items(cents.length)}: ${c.due}';
}
