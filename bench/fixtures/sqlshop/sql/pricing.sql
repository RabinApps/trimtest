create function price_with_tax(p numeric) returns numeric language sql as $$
  select round(p * 1.2, 2)
$$;

create function discount(p numeric, pct int) returns numeric language sql as $$
  select p - p * pct / 100
$$;
