-- A shop without mistakes. Its conditions, keys and rules are of the kinds that real projects have.
CREATE TYPE state AS ENUM ('draft', 'paid', 'sent');
CREATE DOMAIN email AS text CHECK (VALUE ~ '^[^@\s]+@[^@\s]+\.[a-z]+$');
CREATE ROLE app_user NOLOGIN;
CREATE ROLE visitor NOLOGIN;

CREATE FUNCTION current_person() RETURNS uuid LANGUAGE sql STABLE AS $$ SELECT nullif(current_setting('app.person', true), '')::uuid $$;

CREATE TABLE people (
  id uuid PRIMARY KEY,
  email email NOT NULL UNIQUE,
  name text NOT NULL CHECK (length(name) BETWEEN 1 AND 40),
  country char(2) NOT NULL CHECK (country = upper(country)),
  born date CHECK (born < '2020-01-01'),
  manager uuid REFERENCES people (id)
);

CREATE TABLE products (
  code text PRIMARY KEY CHECK (code ~ '^[A-Z]{3}-\d{4}$'),
  price_cents integer NOT NULL CHECK (price_cents > 0),
  sizes text[] NOT NULL CHECK (sizes <@ ARRAY['s', 'm', 'l'] AND cardinality(sizes) > 0),
  settings jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(settings) = 'object'),
  sale tstzrange,
  url text CHECK (url LIKE 'https://%')
);

CREATE TABLE orders (
  number bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  person uuid NOT NULL REFERENCES people (id) ON DELETE CASCADE,
  state state NOT NULL DEFAULT 'draft',
  sent_at timestamptz,
  note varchar(20),
  UNIQUE (number, person),
  CHECK ((state = 'sent') = (sent_at IS NOT NULL))
);

CREATE TABLE lines (
  number bigint NOT NULL,
  person uuid NOT NULL,
  product text NOT NULL REFERENCES products (code),
  amount integer NOT NULL CHECK (amount > 0 AND amount <= 100),
  discount numeric(5, 2) NOT NULL DEFAULT 0 CHECK (discount >= 0 AND discount <= 100),
  PRIMARY KEY (number, product),
  FOREIGN KEY (number, person) REFERENCES orders (number, person) ON DELETE CASCADE
);

-- Each team has a captain, and each captain is in a team.
CREATE TABLE teams (id integer PRIMARY KEY, captain integer NOT NULL);
CREATE TABLE players (id integer PRIMARY KEY, team integer NOT NULL REFERENCES teams (id) DEFERRABLE INITIALLY DEFERRED);
ALTER TABLE teams ADD FOREIGN KEY (captain) REFERENCES players (id) DEFERRABLE INITIALLY DEFERRED;

CREATE TABLE visits (at date NOT NULL, page text NOT NULL) PARTITION BY RANGE (at);
CREATE TABLE visits_old PARTITION OF visits FOR VALUES FROM ('2020-01-01') TO ('2021-01-01');

CREATE TABLE history (id serial PRIMARY KEY, person uuid NOT NULL, email text, at timestamptz NOT NULL DEFAULT now());

CREATE FUNCTION remember() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO history (person, email) VALUES (coalesce(new.id, old.id), new.email);
  RETURN coalesce(new, old);
END $$;
CREATE TRIGGER remember AFTER INSERT OR UPDATE OR DELETE ON people FOR EACH ROW EXECUTE FUNCTION remember();

CREATE FUNCTION refuse_big_orders() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF new.amount > 90 THEN
    RAISE EXCEPTION 'too many' USING ERRCODE = 'division_by_zero';
  END IF;
  RETURN new;
END $$;
CREATE TRIGGER refuse_big_orders BEFORE INSERT OR UPDATE ON lines FOR EACH ROW EXECUTE FUNCTION refuse_big_orders();

CREATE FUNCTION total(order_number bigint) RETURNS numeric LANGUAGE sql STABLE AS $$
  SELECT coalesce(sum(amount * price_cents), 0) FROM lines JOIN products ON code = product WHERE number = order_number
$$;
CREATE FUNCTION average(order_number bigint) RETURNS numeric LANGUAGE plpgsql STABLE AS $$
DECLARE
  items bigint;
BEGIN
  SELECT sum(amount) INTO items FROM lines WHERE number = order_number;
  IF items IS NULL THEN
    RAISE EXCEPTION 'no such order' USING ERRCODE = 'no_data_found';
  END IF;
  RETURN total(order_number) / items;
END $$;
CREATE FUNCTION rename(who uuid, to_name text) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
  UPDATE people SET name = to_name WHERE id = who;
END $$;

CREATE VIEW spending AS SELECT person, sum(amount * price_cents) AS cents FROM lines JOIN products ON code = product GROUP BY person;

ALTER TABLE orders ENABLE ROW LEVEL SECURITY;
CREATE POLICY own ON orders TO app_user USING (person = current_person()) WITH CHECK (person = current_person());
GRANT SELECT, INSERT, UPDATE, DELETE ON orders TO app_user, visitor;
