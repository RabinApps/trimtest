begin;
create extension if not exists pgtap;
\ir ../sql/pricing.sql
select plan(3);
select is(price_with_tax(50), 60.00, 'tax on 50');
select is(price_with_tax(0), 0.00, 'tax on nothing');
select is(discount(100, 10), 90::numeric, 'ten percent off');
select * from finish();
rollback;
