begin;
\ir ../sql/schema.sql
insert into products values (1, 'pen', 2, 5);
do $$ begin
  begin
    insert into orders values (1, 42, 1);
    assert false, 'a foreign key must reject an unknown product';
  exception when foreign_key_violation then null;
  end;
  begin
    insert into products values (2, null, 1, 1);
    assert false, 'a product needs a name';
  exception when not_null_violation then null;
  end;
end $$;
rollback;
