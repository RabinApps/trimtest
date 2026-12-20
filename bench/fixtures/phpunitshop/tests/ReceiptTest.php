<?php
namespace Acme\Shop\Tests;

use Acme\Shop\Receipt;
use PHPUnit\Framework\TestCase;

class ReceiptTest extends TestCase
{
    public function testRenders(): void
    {
        $this->assertSame('due 220 USD', (new Receipt())->render(200));
    }
}
