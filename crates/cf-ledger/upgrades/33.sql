-- From layout 32 to 33:
-- - projects.specs_on, specs_folder, specs_variant: per-project Specmint overrides
-- - app_settings: host-wide key/value settings (starting with default Specmint config)
ALTER TABLE projects ADD COLUMN specs_on INTEGER CHECK (specs_on IS NULL OR specs_on IN (0, 1));
ALTER TABLE projects ADD COLUMN specs_folder TEXT;
ALTER TABLE projects ADD COLUMN specs_variant TEXT CHECK (specs_variant IS NULL OR specs_variant IN ('core', 'core-html', 'tdd', 'tdd-html'));
CREATE TABLE app_settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
