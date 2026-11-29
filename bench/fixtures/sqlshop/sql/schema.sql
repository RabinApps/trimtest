create table products (id int primary key, name text not null, price numeric not null, qty int not null);
create table orders (id int primary key, product_id int not null references products(id), units int not null);
