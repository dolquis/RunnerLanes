single
| [
    (.event | word),
    (.run_attempt | whole),
    (.repository.id | whole),
    (.head_repository.id | whole),
    (.actor.type | word),
    (.triggering_actor.type | word)
  ]
| join(" ")
