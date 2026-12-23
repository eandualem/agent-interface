def clean(text):
    rule = r'^\s*#\s*(.*)$'
    return re.sub(rule, "", text)
# Keep indentation elsewhere.
