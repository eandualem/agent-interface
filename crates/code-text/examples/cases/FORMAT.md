One case is two files: `LANGUAGE-NAME.EXT` (the code) and `LANGUAGE-NAME.expect`.

`.expect`: first line `# risk: below` (a wrong colour runs on to later lines) or `# risk: line`.
Then one expectation a line, fields separated by one TAB:

    LINE <TAB> TEXT <TAB> WHAT [<TAB> OCCURRENCE]

- LINE: counted from 1.
- TEXT: literal, all of one class. Contains no tab.
- WHAT: keyword, type, function, comment, punctuation, string, number, plain; or name:function, name:type, name:module, name:value, name:implementation, name:section.
- OCCURRENCE: only when TEXT stands more than once on that line; counted from 1.

Colours: only what matters, always including something on the lines after a risky place.
Names: every name of the file, so one too many also counts as wrong. None at all: a line `# names: none`.
