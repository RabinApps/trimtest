<?php
// Listed in composer.json `autoload.files`: loaded on every request by the autoloader, not by any `use`.
function shop_label(int $cents): string
{
    return 'due ' . $cents;
}
