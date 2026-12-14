package com.acme.shop;

import org.springframework.stereotype.Service;

@Service
public class OrderService {
    private final PricingService pricing;

    public OrderService(PricingService pricing) {
        this.pricing = pricing;
    }

    public String receipt(long subtotal) {
        return "due " + pricing.total(subtotal);
    }
}
