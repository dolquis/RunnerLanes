# Compare what ran with what had to run. The output is "passed" or one line per
# problem. The guide is docs/selector.md.
#
# A named job covers the check with its own ID. Any other job is a split. Each
# of its parts sets one output, whose name is a check ID and whose value is the
# number of parts.

def words: [splits("[ \n]+") | select(. != "")];
def repeated: group_by(.) | map(select(length > 1)[0]);
def has_id($ids): . as $id | any($ids[]; . == $id);
# Names of outputs and routes come from other jobs and reach the log.
def shown: if test("\\A[A-Za-z0-9._-]{1,64}\\z") then . else "?" end;

($ENV.NEEDS | fromjson) as $needs
| $ENV.SELECT as $select
| ($ENV.CHECKS | words) as $checks
| ($ENV.UNNEEDED | words) as $unneeded
| ($checks + ($ENV.HOSTED | words)) as $all
| ($all - $unneeded) as $expected
| ($needs[$select].outputs // {}) as $selection
| ($selection.routes // "") as $routes
| [
    $needs | del(.[$select]) | to_entries[]
    | .key as $job | .value.result as $result
    # An output without a value can be absent or empty.
    | (.value.outputs // {} | with_entries(select(.value != ""))) as $parts
    | if $job | has_id($all) then {$job, $result, split: false, covers: [$job]}
      else {$job, $result, split: true, covers: ($parts | keys),
        # Two parts with one name leave fewer names than parts.
        whole: all($parts[]; . == ($parts | length | tostring))}
      end
  ] as $jobs
| [$jobs[].covers[]] as $covered
| [
    (if $needs | has($select) | not then "\($select): is not in needs" else empty end),
    (if ($selection.failure // "") != "" then "\($select): failed with \($selection.failure | shown)"
     elif $routes != "" then
       # A configuration that changed during the run has other checks.
       (if ($routes | try (fromjson | keys) catch null) == ($checks | sort) then empty
        else "\($select): the routes do not match the configuration" end)
     elif $ENV.MODE != "auto" then "\($select): ended without a result"
     else empty end),
    (if $checks == [] then "the configuration has no checks" else empty end),
    (if $expected == [] then "no check is needed" else empty end),
    ($all | repeated[] | "\(shown): is listed twice"),
    ($unneeded - $all - [$jobs[] | select(.split).job] | .[]
      | "\(shown): is not needed, but is not a check either"),
    ($jobs[]
      | if .result == "success" then
          (if .split and .covers == [] then "\(.job): is neither a check nor a split with a result"
           elif .split and (.whole | not) then "\(.job): has repeated or lost parts"
           else empty end)
        # A skipped split covers nothing, so its own ID has to be declared.
        elif .result == "skipped" and [.job] - $unneeded == [] then empty
        else "\(.job): \(.result | shown)" end),
    ($covered | repeated[] | "\(shown): ran twice"),
    ($covered - $all | .[] | "\(shown): ran, but is not in the configuration"),
    ($expected - $covered | .[] | "\(shown): did not run")
  ]
| if . == [] then "passed" else .[] end
