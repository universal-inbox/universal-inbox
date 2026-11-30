ALTER TABLE task ADD COLUMN project TEXT;
UPDATE task
   SET project = context.name
  FROM context
 WHERE context.id = task.context_id;
ALTER TABLE task ALTER COLUMN project SET NOT NULL;

ALTER TABLE task ALTER COLUMN context_id DROP NOT NULL;
ALTER TABLE task
  DROP CONSTRAINT task_context_id_fkey,
  ADD CONSTRAINT task_context_id_fkey
    FOREIGN KEY (context_id) REFERENCES context(id) ON DELETE SET NULL;

DROP TRIGGER context_rename_task_search ON context;
DROP FUNCTION context_rename_task_search();

CREATE OR REPLACE FUNCTION task_trigger() RETURNS trigger AS $$
begin
  new.title_project_tags_tsv :=
    setweight(to_tsvector('pg_catalog.english', new.title), 'A') ||
    setweight(to_tsvector('pg_catalog.english', new.project), 'C') ||
    setweight(to_tsvector('pg_catalog.english', new.tags::text), 'D');
  return new;
end
$$ LANGUAGE plpgsql;

DROP TRIGGER task_tsvector_update ON task;
CREATE TRIGGER task_tsvector_update BEFORE
  UPDATE ON task
  FOR EACH ROW
    WHEN (
      OLD.title IS DISTINCT FROM NEW.title
      OR OLD.project IS DISTINCT FROM NEW.project
      OR OLD.tags IS DISTINCT FROM NEW.tags
    )
    EXECUTE FUNCTION task_trigger();

DROP FUNCTION task_search_vector(TEXT, TEXT, TEXT[]);

CREATE OR REPLACE FUNCTION audit_task_change() RETURNS TRIGGER AS $$
DECLARE
  actor JSONB;
  task_row JSONB;
BEGIN
  IF TG_OP <> 'INSERT' AND NOT EXISTS (SELECT 1 FROM "user" WHERE id = OLD.user_id) THEN
    RETURN NULL;
  END IF;

  IF TG_OP = 'DELETE' THEN
    actor := audit_actor(TG_OP, TG_TABLE_NAME);
    INSERT INTO audit_event
      (user_id, entity_kind, entity_id, action, title, source_kind, changes, actor, actor_kind)
    VALUES
      (OLD.user_id, 'Task', OLD.id, 'Removed', OLD.title, OLD.kind::TEXT,
       jsonb_build_object('status', audit_change(OLD.status, NULL)), actor, actor->>'kind');
    RETURN NULL;
  END IF;

  actor := audit_actor(TG_OP, TG_TABLE_NAME);

  IF TG_OP = 'INSERT' THEN
    task_row := to_jsonb(NEW);
    INSERT INTO audit_event
      (user_id, entity_kind, entity_id, action, title, source_kind, changes, params, actor, actor_kind)
    VALUES
      (NEW.user_id, 'Task', NEW.id, 'Created', NEW.title, NEW.kind::TEXT,
       jsonb_build_object('status', audit_change(NULL, NEW.status)),
       jsonb_build_object(
         'kind', NEW.kind,
         'project', NEW.project,
         'title', NEW.title,
         'due_at', NEW.due_at,
         'priority', NEW.priority,
         'body_present', COALESCE(octet_length(NEW.body_enc) > 31, false)
                         OR COALESCE(task_row->>'body', '') <> ''
       ),
       actor, actor->>'kind');
  ELSE
    INSERT INTO audit_event
      (user_id, entity_kind, entity_id, action, title, source_kind, changes, actor, actor_kind)
    VALUES
      (NEW.user_id, 'Task', NEW.id, 'Updated', NEW.title, NEW.kind::TEXT,
       jsonb_build_object('status', audit_change(OLD.status, NEW.status)), actor, actor->>'kind');
  END IF;
  RETURN NULL;
END
$$ LANGUAGE plpgsql;
