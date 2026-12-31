-- A phone number is optional, but the trigger does not know that.
CREATE TABLE customers (id uuid PRIMARY KEY, name text NOT NULL, phone text);
CREATE FUNCTION tidy_phone() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  digits text NOT NULL := '';
BEGIN
  digits := regexp_replace(new.phone, '\D', '', 'g');
  new.phone := digits;
  RETURN new;
END $$;
CREATE TRIGGER tidy_phone BEFORE INSERT OR UPDATE ON customers FOR EACH ROW EXECUTE FUNCTION tidy_phone();
