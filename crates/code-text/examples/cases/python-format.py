def status(job, width):
    return f"{{queued}} {job.title().upper():>{width}}!"
