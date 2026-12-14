<?php
namespace Acme\Shop;

class Pricing implements Rates
{
    public function total(int $subtotal): int
    {
        return $subtotal + (int) round($subtotal * self::TAX);
    }
}
