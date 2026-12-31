-- Doubles a text as often as it is told to.
CREATE FUNCTION pile(times integer) RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
  heap text := repeat('x', 1000);
BEGIN
  FOR i IN 1..times LOOP
    heap := heap || heap;
  END LOOP;
  RETURN length(heap);
END $$;
