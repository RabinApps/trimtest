<?php
namespace Acme\Shop\Tests;

use Acme\Shop\Pricing;

class PricingTest extends BaseTestCase
{
    public function testTotalAddsTax(): void
    {
        $this->assertSame(110, (new Pricing())->total(100));
    }
}
