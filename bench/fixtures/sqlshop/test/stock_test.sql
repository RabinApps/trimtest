begin;
\ir ../sql/schema.sql
\ir ../sql/stock.sql
insert into products values (1, 'pen', 2, 5), (2, 'ink', 9, 0);
do $$ begin
  assert in_stock(1), 'a product with units is in stock';
  assert not in_stock(2), 'a product with none is not';
  perform restock(2, 3);
  assert in_stock(2), 'restocking puts it back';
  assert not in_stock(99), 'an unknown product is not in stock';
end $$;
rollback;
