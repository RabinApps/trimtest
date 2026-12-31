-- Fails for a month without days off, and only then.
CREATE TABLE months (id integer PRIMARY KEY, worked integer NOT NULL CHECK (worked >= 0), off integer NOT NULL CHECK (off >= 0));
CREATE FUNCTION balance(month integer) RETURNS integer LANGUAGE plpgsql STABLE AS $$
DECLARE
  m months;
BEGIN
  SELECT * INTO m FROM months WHERE id = month;
  IF NOT found THEN
    RETURN NULL;
  END IF;
  RETURN m.worked / m.off;
END $$;
