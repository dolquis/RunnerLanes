# Check the shape of the configuration and print one line per entry. A problem
# is reported by its position, never by its content.
def need($at; ok): if ok then . else error({at: $at}) end;
def fields($required; $optional):
  type == "object" and ($required - keys) == [] and (keys - $required - $optional) == [];
def words: type == "array" and all(.[]; is_word);
def capabilities: if has("capabilities") then .capabilities else [] end;
def joined: "," + join(",");
def entries($name): .[$name] | need($name; type == "array") | to_entries[]
  | "\($name)[\(.key)]" as $at | .value | {at: $at, entry: .};
def row($required; $optional; ok; text):
  .at as $at | .entry
  | need($at; fields($required; $optional)) | need($at; ok) | text;

try (
  single
  | need("config"; fields(
      ["version", "repositories", "candidates", "fallbacks", "checks", "runs_on"];
      ["local_wait_seconds"]))
  | need("version"; .version == 1)
  | [
      (if has("local_wait_seconds") then .local_wait_seconds
        | need("local_wait_seconds"; is_whole) | "wait \(.)" else empty end),
      (entries("repositories") | row(["id", "trust_domain"]; [];
        (.id | is_whole) and (.trust_domain | is_word);
        "repository \(.id) \(.trust_domain)")),
      (entries("candidates") | row(
        ["id", "target", "repository", "machine", "purpose", "acceptance"]; ["capabilities"];
        (.repository | is_whole) and ([.id, .target, .machine, .purpose, .acceptance] | words)
          and (capabilities | words);
        "candidate \(.id) \(.target) \(capabilities | joined) \(.repository) \(.machine) \(.purpose) \(.acceptance)")),
      (entries("fallbacks") | row(["id", "target"]; ["capabilities"];
        ([.id, .target] | words) and (capabilities | words);
        "fallback \(.id) \(.target) \(capabilities | joined)")),
      (entries("checks") | row(
        ["id", "target", "candidates", "fallback"]; ["capabilities", "priority"];
        ([.id, .target, .fallback] | words) and (.candidates | words)
          and (capabilities | words)
          and (if has("priority") then .priority | is_whole and . <= 255 else true end);
        "check \(.id) \(.target) \(capabilities | joined) \(.candidates | joined) \(.fallback) \(.priority // 0)")),
      (.runs_on | need("runs_on"; type == "object") | to_entries | to_entries[]
        | "runs_on[\(.key)]" as $at | .value
        | .value |= (if type == "array" then . else [.] end)
        | need($at; (.key | is_word) and (.value | words and length > 0))
        | "runs_on \(.key) \(.value | joined)"),
      "end"
    ][]
) catch "invalid \(if type == "object" then .at else "config" end)"
