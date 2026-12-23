def formatter(prefix):
    def render(value):
        return f"{prefix}: {value!r}"
    return render
