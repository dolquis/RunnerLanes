single
| [(.id | whole), (if .private == true then .visibility | word else "?" end)]
| join(" ")
