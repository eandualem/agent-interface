MAX_DELAY = 1_200
def delay(retry=False):
    return 2.5e-3 if retry else None
