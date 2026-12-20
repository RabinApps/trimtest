<?php
namespace Acme\Shop\Tests;

use PHPUnit\Framework\TestCase;

class UnrelatedTest extends TestCase
{
    public function testMath(): void
    {
        $this->assertSame(4, 2 + 2);
    }
}
