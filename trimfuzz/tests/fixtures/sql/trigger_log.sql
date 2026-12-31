-- An email address is optional for a member, and required in the log that the trigger writes.
CREATE TABLE members (id integer PRIMARY KEY, email text);
CREATE TABLE joined (email text NOT NULL);
CREATE FUNCTION log_member() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO joined VALUES (new.email);
  RETURN new;
END $$;
CREATE TRIGGER log_member AFTER INSERT ON members FOR EACH ROW EXECUTE FUNCTION log_member();
