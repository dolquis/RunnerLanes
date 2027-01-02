# GitHub's own labels start with "+" and the runner's own claims with "-".
def need(ok): if ok then . else error("unexpected field") end;
single
| need((.total_count | is_whole) and (.runners | type == "array"))
| "total \(.total_count)",
  (.runners[]
    | need((.id | is_whole) and (.busy | type == "boolean") and (.labels | type == "array"))
    | "runner \(.id) \(.os | word) \(.status | word) \(.busy) \(
        .labels | map((if .type == "read-only" then "+" else "-" end) + (.name | word))
        | "," + join(","))"),
  "end"
