create function in_stock(pid int) returns boolean language sql as $$
  select exists (select 1 from products where products.id = pid and qty > 0)
$$;

create function restock(pid int, n int) returns void language sql as $$
  update products set qty = qty + n where products.id = pid
$$;
