package com.acme.shop;

import org.springframework.boot.test.context.SpringBootTest;

// The Spring context is declared once, here; the test classes only extend it. A selector that discovers tests by
// looking for @Test / @SpringBootTest on the class itself sees the subclasses as plain sources.
@SpringBootTest
abstract class AbstractShopTest {
}
