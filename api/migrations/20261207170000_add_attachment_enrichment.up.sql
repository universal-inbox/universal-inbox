-- What the connected provider knows of an attached link (title, last edit, breadcrumb). Plain
-- text from the provider, kept apart from `title`, which is what the user typed: dropping the
-- enrichment when the integration is disconnected loses nothing the user wrote.
ALTER TABLE attachment ADD COLUMN enrichment JSONB;

UPDATE attachment SET kind = 'Url', provider = NULL WHERE kind <> 'Url' OR provider IS NOT NULL;

-- A ThirdPartyItem is a link its provider recognised and enriched; a Url is neither.
ALTER TABLE attachment
  ADD CONSTRAINT attachment_kind_matches_enrichment CHECK (
    (kind = 'Url' AND provider IS NULL AND enrichment IS NULL)
    OR (kind = 'ThirdPartyItem' AND provider IS NOT NULL AND enrichment IS NOT NULL)
  );
