WITH pairs AS (
    SELECT json_extract(key, '$[0]') AS x, json_extract(key, '$[1]') AS y, n
    FROM counts WHERE pattern = 'pair'
), neighbors AS (
    SELECT *, count(*) OVER (PARTITION BY x) AS followers,
              count(*) OVER (PARTITION BY y) AS predecessors
    FROM pairs
)
SELECT p.x AS "left", p.y AS "right", p.n AS count,
       log2(1.0 * p.n * p.followers / a.n)
     + log2(1.0 * p.n * p.predecessors / b.n) AS score
FROM neighbors AS p
JOIN counts AS a ON a.pattern = 'word' AND a.key = json_array(p.x)
JOIN counts AS b ON b.pattern = 'word' AND b.key = json_array(p.y)
ORDER BY p.x, p.y;
