begin;
\ir ../sql/pricing.sql
do $$ begin
  assert price_with_tax(100) = 120.00, 'tax is 20%';
  assert discount(200, 25) = 150, 'discount is a percentage';
  assert discount(80, 0) = 80, 'no discount keeps the price';
end $$;
rollback;
