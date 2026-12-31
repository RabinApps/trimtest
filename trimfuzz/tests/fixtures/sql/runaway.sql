-- Never ends for a step of zero or less.
CREATE FUNCTION steps(until integer, step integer) RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
  n integer := 0;
  at bigint := 0;
BEGIN
  WHILE at < until LOOP
    at := at + step;
    n := n + 1;
  END LOOP;
  RETURN n;
END $$;
