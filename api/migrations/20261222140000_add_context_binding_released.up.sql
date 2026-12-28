-- A context released by a change of context provider: still bound to its project, no longer
-- mirrored, and mirrored again when its provider becomes the context provider again.
ALTER TABLE context
  ADD COLUMN binding_released BOOLEAN NOT NULL DEFAULT FALSE,
  ADD CONSTRAINT context_released_is_bound_not_mirrored CHECK (
    NOT binding_released OR binding_mirrored IS FALSE
  );

-- Until now only a change of context provider left a context bound and not mirrored
UPDATE context SET binding_released = TRUE WHERE binding_mirrored = FALSE;
