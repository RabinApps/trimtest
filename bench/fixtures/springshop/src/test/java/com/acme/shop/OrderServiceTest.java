package com.acme.shop;

import static org.junit.jupiter.api.Assertions.assertEquals;

import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;

class OrderServiceTest extends AbstractShopTest {
    @Autowired
    OrderService orders;

    @Test
    void receiptIncludesTax() {
        assertEquals("due 330", orders.receipt(300));
    }
}
