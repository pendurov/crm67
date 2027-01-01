-- CRM 67 — изменённая версия today CRM, 2027-01-01.
-- C clusters only fold ASCII with lower(). Keep Cyrillic searches independent of the server locale.
CREATE FUNCTION crm67_lower(raw text) RETURNS text LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
 SELECT lower(translate(raw,
  'АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯЂЈЉЊЋЏČĆĐŠŽ',
  'абвгдеёжзийклмнопрстуфхцчшщъыьэюяђјљњћџčćđšž'))
$$;
