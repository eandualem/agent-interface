query = '''
    SELECT 'active', "count"
    FROM jobs WHERE tag = '#ready'
'''
def fetch(db):
    return db.execute(query)
