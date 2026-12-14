// Not listed in `workspace:` or melos.yaml: an independent package with its own pubspec that path-depends on core.
import 'package:acme_core/acme_core.dart';

int legacyTotal(List<int> prices) => total(prices, 0.2);
