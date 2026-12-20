<?php
namespace Acme\Shop;

// Loaded for its constant only: no line of an interface executes, so a line-coverage driver cannot see that a test
// depended on this file. The include list can.
interface Rates
{
    public const TAX = 0.1;
}
