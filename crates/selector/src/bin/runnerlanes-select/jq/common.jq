# Only numbers and short plain words leave these programs. Other text becomes
# "?", which no configured name can equal.
def is_word: type == "string" and test("\\A[A-Za-z0-9._-]{1,64}\\z");
def is_whole: type == "number" and . == floor and . >= 0 and . <= 9007199254740991;
def word: if is_word then . else "?" end;
def whole: if is_whole then tostring else "?" end;
def single: if length == 1 then .[0] else error("not one document") end;
