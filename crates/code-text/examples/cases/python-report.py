def report(batch):
    return f"""Batch {batch.name}
Completed: {len(batch.items)}
Latest: {batch.latest().isoformat()}"""
def total(batch):
    return len(batch.items)
