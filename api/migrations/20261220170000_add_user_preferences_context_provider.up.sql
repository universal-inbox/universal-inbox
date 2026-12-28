ALTER TABLE user_preferences
  ADD COLUMN context_provider_kind TEXT
  CHECK (context_provider_kind IN ('Todoist', 'TickTick'));
