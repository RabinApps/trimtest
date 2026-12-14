<?php
namespace Acme\Shop;

class Receipt
{
    public function __construct(private Pricing $pricing = new Pricing())
    {
    }

    public function render(int $subtotal): string
    {
        $config = require __DIR__ . '/../config/shop.php';
        return shop_label($this->pricing->total($subtotal)) . ' ' . $config['currency'];
    }
}
