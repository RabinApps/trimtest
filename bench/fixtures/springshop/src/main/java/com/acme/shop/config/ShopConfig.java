package com.acme.shop.config;

import com.acme.shop.TaxPolicy;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;

@Configuration
public class ShopConfig {
    @Bean
    public TaxPolicy taxPolicy() {
        return () -> 0.1;
    }
}
