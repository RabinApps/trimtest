package com.acme.shop;

import static org.junit.jupiter.api.Assertions.assertEquals;

import org.junit.jupiter.api.Test;

// No Spring, no extends: reaches nothing in the app. A selection that picks it for any change is over-selecting.
class PlainMathTest {
    @Test
    void addsUp() {
        assertEquals(4, 2 + 2);
    }
}
