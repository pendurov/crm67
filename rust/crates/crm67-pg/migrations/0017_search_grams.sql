-- CRM 67 — изменённая версия today CRM, 2027-01-02.
-- Candidate lookup for the bounded second pass. Exact scoring stays in crm-core.
CREATE FUNCTION crm67_grams(raw text) RETURNS text[] LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE RETURN (
 WITH normalized AS (
    SELECT regexp_replace(replace(crm67_lower(raw),'ё','е'),'[^a-zа-я0-9]+',' ','g') s
 ), variants AS (
    SELECT s FROM normalized UNION ALL
    SELECT regexp_replace(s,'[^0-9]','','g') FROM normalized UNION ALL
    SELECT translate(s,'абвгдежзийклмнопрстуфхцчшщъыьэюя','abvgdezziiklmnoprstufhtcssiiieua') FROM normalized
 ), tokens AS (
    SELECT '  '||token t FROM variants CROSS JOIN LATERAL unnest(string_to_array(s,' ')) token
    WHERE length(token)>=3
 )
 SELECT coalesce(array_agg(DISTINCT substr(t,i,3)),ARRAY[]::text[])
 FROM tokens CROSS JOIN LATERAL generate_series(1,length(t)-2) i
);
CREATE INDEX crm67_deal_grams ON deals USING gin(crm67_grams(name)) WHERE deleted_at IS NULL;
CREATE INDEX crm67_contact_grams ON contacts USING gin(crm67_grams(name||' '||phone||' '||work_phone||' '||email||' '||email2||' '||email3)) WHERE deleted_at IS NULL;
CREATE INDEX crm67_company_grams ON companies USING gin(crm67_grams(name||' '||phone||' '||email||' '||email2||' '||email3)) WHERE deleted_at IS NULL;
