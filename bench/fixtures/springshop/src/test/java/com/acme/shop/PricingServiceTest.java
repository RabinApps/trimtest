package com.acme.shop;

import static org.junit.jupiter.api.Assertions.assertEquals;

import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;

class PricingServiceTest extends AbstractShopTest {
    @Autowired
    PricingService pricing;

    @Test
    void totalAddsTax() {
        assertEquals(110, pricing.total(100));
    }
}
