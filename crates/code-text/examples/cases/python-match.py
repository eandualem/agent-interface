def score(match):
    match match.kind:
        case "final":
            return 3
        case _:
            return 1
