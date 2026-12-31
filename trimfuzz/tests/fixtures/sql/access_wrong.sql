-- Everyone sees only their own letters, but the rule for changing them lets everyone in.
CREATE TABLE letters (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), user_id uuid NOT NULL REFERENCES auth.users (id), body text NOT NULL);
ALTER TABLE letters ENABLE ROW LEVEL SECURITY;
CREATE POLICY seen ON letters FOR SELECT TO authenticated USING (user_id = auth.uid());
CREATE POLICY added ON letters FOR INSERT TO authenticated WITH CHECK (user_id = auth.uid());
CREATE POLICY changed ON letters FOR UPDATE TO authenticated USING (true);
CREATE POLICY deleted ON letters FOR DELETE TO authenticated USING (user_id = auth.uid());
