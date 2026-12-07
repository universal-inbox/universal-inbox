-- A task still unbound is bound to the inbox of the task manager it lives in (its sink item,
-- else its source item). Any task left without a context makes the NOT NULL below fail.
WITH task_manager AS (
  SELECT DISTINCT ON (task.id)
    task.id AS task_id,
    task.user_id,
    CASE item.kind::TEXT WHEN 'TodoistItem' THEN 'Todoist' ELSE 'TickTick' END AS provider
  FROM task
  JOIN third_party_item item ON item.id IN (task.sink_item_id, task.source_item_id)
  WHERE task.context_id IS NULL
    AND item.kind::TEXT IN ('TodoistItem', 'TickTickItem')
  ORDER BY task.id, item.id = task.sink_item_id DESC
)
UPDATE task
   SET context_id = context.id
  FROM task_manager
  JOIN context
    ON context.user_id = task_manager.user_id
   AND context.binding_provider::TEXT = task_manager.provider
   AND context.is_inbox
 WHERE task.id = task_manager.task_id;

ALTER TABLE task ALTER COLUMN context_id SET NOT NULL;
ALTER TABLE task
  DROP CONSTRAINT task_context_id_fkey,
  ADD CONSTRAINT task_context_id_fkey FOREIGN KEY (context_id) REFERENCES context(id);

CREATE FUNCTION task_search_vector(title TEXT, context_name TEXT, tags TEXT[]) RETURNS TSVECTOR AS $$
  SELECT setweight(to_tsvector('pg_catalog.english', title), 'A') ||
         setweight(to_tsvector('pg_catalog.english', context_name), 'C') ||
         setweight(to_tsvector('pg_catalog.english', tags::text), 'D')
$$ LANGUAGE sql;

CREATE OR REPLACE FUNCTION task_trigger() RETURNS trigger AS $$
begin
  new.title_project_tags_tsv := task_search_vector(
    new.title,
    (SELECT name FROM context WHERE id = new.context_id),
    new.tags
  );
  return new;
end
$$ LANGUAGE plpgsql;

DROP TRIGGER task_tsvector_update ON task;
CREATE TRIGGER task_tsvector_update BEFORE
  UPDATE ON task
  FOR EACH ROW
    WHEN (
      OLD.title IS DISTINCT FROM NEW.title
      OR OLD.context_id IS DISTINCT FROM NEW.context_id
      OR OLD.tags IS DISTINCT FROM NEW.tags
    )
    EXECUTE FUNCTION task_trigger();

CREATE FUNCTION context_rename_task_search() RETURNS trigger AS $$
begin
  UPDATE task
     SET title_project_tags_tsv = task_search_vector(title, new.name, tags)
   WHERE context_id = new.id;
  return null;
end
$$ LANGUAGE plpgsql;

CREATE TRIGGER context_rename_task_search AFTER
  UPDATE OF name ON context
  FOR EACH ROW
    WHEN (OLD.name IS DISTINCT FROM NEW.name)
    EXECUTE FUNCTION context_rename_task_search();

UPDATE task
   SET title_project_tags_tsv = task_search_vector(
     title,
     (SELECT name FROM context WHERE id = task.context_id),
     tags
   );

CREATE OR REPLACE FUNCTION audit_task_change() RETURNS TRIGGER AS $$
DECLARE
  actor JSONB;
  task_row JSONB;
BEGIN
  -- Deleting the user cascades to their tasks (deleted, or `task_id` set to NULL): their
  -- audit rows go with them, so nothing is recorded for a user that no longer exists.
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
    -- Read through JSON so that dropping the plaintext `body` column does not break the trigger.
    task_row := to_jsonb(NEW);
    INSERT INTO audit_event
      (user_id, entity_kind, entity_id, action, title, source_kind, changes, params, actor, actor_kind)
    VALUES
      (NEW.user_id, 'Task', NEW.id, 'Created', NEW.title, NEW.kind::TEXT,
       jsonb_build_object('status', audit_change(NULL, NEW.status)),
       jsonb_build_object(
         'kind', NEW.kind,
         'context_id', NEW.context_id,
         'context_name', (SELECT name FROM context WHERE id = NEW.context_id),
         'title', NEW.title,
         'due_at', NEW.due_at,
         'priority', NEW.priority,
         -- The body is encrypted and never copied, only whether one is set. An encrypted empty
         -- body is 31 bytes: 3 header + 12 nonce + 16 tag (api/src/utils/crypto.rs).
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

ALTER TABLE task DROP COLUMN project;
