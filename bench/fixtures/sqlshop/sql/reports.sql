create view order_totals as
  select o.id, o.units * price_with_tax(p.price) as total
  from orders o join products p on p.id = o.product_id;
