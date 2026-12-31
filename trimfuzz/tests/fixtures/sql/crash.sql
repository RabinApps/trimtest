-- Stands in for an extension with a bug: it breaks the process that serves the connection.
CREATE FUNCTION break(n integer) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
  IF n < 0 THEN
    COPY (SELECT 1) TO PROGRAM 'kill -SEGV $PPID';
  END IF;
END $$;
