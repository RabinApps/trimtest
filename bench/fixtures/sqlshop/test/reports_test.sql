begin;
\ir ../sql/schema.sql
\ir ../sql/pricing.sql
\ir ../sql/reports.sql
insert into products values (1, 'pen', 10, 5);
insert into orders values (1, 1, 3);
do $$ begin
  assert (select total from order_totals where id = 1) = 36.00, 'three pens with tax';
  assert (select count(*) from order_totals) = 1, 'one order';
end $$;
rollback;
