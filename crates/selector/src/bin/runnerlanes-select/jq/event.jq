single
| [
    (.repository.id | whole),
    (.repository.visibility | word),
    (.pull_request.head.repo.id | whole),
    (.pull_request.user.type | word)
  ]
| join(" ")
