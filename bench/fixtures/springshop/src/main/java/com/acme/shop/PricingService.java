package com.acme.shop;

import org.springframework.stereotype.Service;

@Service
public class PricingService {
    private final TaxPolicy tax;

    // TaxPolicy is a bean from config/ShopConfig: the only link is Spring's injection, there is no import.
    public PricingService(TaxPolicy tax) {
        this.tax = tax;
    }

    public long total(long subtotal) {
        return subtotal + Math.round(subtotal * tax.rate());
    }
}
