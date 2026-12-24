//! From the scopes around a piece of text to its [`Class`].

use std::sync::LazyLock;

use syntect::parsing::Scope;

use crate::colour::Class::{self, *};

/// What a scope says about the text in it.
#[derive(Clone, Copy, Debug)]
enum Says {
    /// It has this class, but for what a scope inside says otherwise.
    Is(Class),
    /// All of it has this class, but for what another [`Says::All`] or
    /// [`Says::Code`] inside takes out.
    All(Class),
    /// A keyword if it is a word, punctuation if it is a sign.
    Operator,
    /// It is code, whatever is around it.
    Code,
}
use Says::*;

/// What scopes say, by how they start. The longest that fits counts, and a
/// scope that none of them fits says nothing.
const RULES: &[(&str, Says)] = &[
    ("comment", All(Comment)),
    ("constant", Is(Number)),
    ("constant.character", Is(String)),
    ("constant.language", Is(Keyword)),
    ("constant.other.language-name", Is(Type)),
    ("constant.other.reference.link", Is(String)),
    ("entity.name", Is(Type)),
    ("entity.name.function", Is(Function)),
    ("entity.name.macro", Is(Function)),
    ("entity.name.reference.link", Is(Link)),
    ("entity.name.section", Is(Heading)),
    ("entity.name.tag.toml", Is(Keyword)),
    ("entity.name.tag.yaml", Is(Keyword)),
    ("entity.other.inherited-class", Is(Type)),
    ("keyword", Is(Keyword)),
    ("keyword.control.flow.alias", Is(Type)),
    ("keyword.control.flow.block-scalar", Is(Punctuation)),
    ("keyword.control.heredoc-token", All(String)),
    ("keyword.control.property", Is(Type)),
    ("keyword.generator", Is(Punctuation)),
    ("keyword.operator", Operator),
    ("markup.bold", Is(Strong)),
    ("markup.heading", Is(Heading)),
    ("markup.italic", Is(Emphasis)),
    ("markup.list.numbered.bullet", All(Number)),
    ("markup.list.unnumbered.bullet", All(Number)),
    ("markup.raw.inline", All(Literal)),
    ("markup.strikethrough", All(Comment)),
    ("markup.underline.link", All(String)),
    ("meta.annotation.rust", All(Punctuation)),
    ("meta.brace", Is(Punctuation)),
    ("meta.group.expansion.arithmetic", Code),
    ("meta.group.expansion.command", Code),
    ("meta.group.expansion.parameter", All(Type)),
    ("meta.link.inline.description", Is(Link)),
    ("meta.link.reference.description", Is(Link)),
    ("meta.mapping.key.json", All(Keyword)),
    ("meta.template.expression", Code),
    ("punctuation", Is(Punctuation)),
    ("punctuation.decorator", Is(Function)),
    ("punctuation.definition.alias", Is(Type)),
    ("punctuation.definition.anchor", Is(Type)),
    ("punctuation.definition.annotation", Is(Function)),
    ("punctuation.definition.comment", Is(Comment)),
    ("punctuation.definition.numeric", Is(Number)),
    ("punctuation.definition.string", Is(String)),
    ("punctuation.separator.date", Is(Number)),
    ("punctuation.separator.decimal", Is(Number)),
    ("punctuation.separator.time", Is(Number)),
    ("source", Code),
    ("source.embedded", All(Comment)),
    ("storage", Is(Keyword)),
    ("storage.modifier.chomping-indicator", Is(Punctuation)),
    ("storage.modifier.lifetime", Is(Type)),
    ("storage.type.function.arrow", Is(Punctuation)),
    ("storage.type.numeric", Is(Number)),
    ("storage.type.string", Is(String)),
    ("storage.type.tag-handle", Is(Type)),
    ("string", All(String)),
    // Keys and numbers stand in these.
    ("string.quoted.double.json", Is(String)),
    ("string.unquoted.plain", Is(String)),
    ("support.class", Is(Type)),
    ("support.constant", Is(Number)),
    ("support.function", Is(Function)),
    ("support.function.test", Is(Punctuation)),
    ("support.macro", Is(Function)),
    ("support.type", Is(Type)),
    ("variable.annotation", Is(Function)),
    ("variable.function", Is(Function)),
    ("variable.language", Is(Keyword)),
    ("variable.other.alias", Is(Type)),
    // In TypeScript this is every name after `const`.
    ("variable.other.constant.js", Is(Number)),
    ("variable.other.constant.python", Is(Number)),
    ("variable.other.constant.rust", Is(Number)),
];

/// The rules by scope, the longest first.
static SCOPES: LazyLock<Vec<(Scope, Says)>> = LazyLock::new(|| {
    let scope = |name: &str| Scope::new(name).expect("no scope of these is too long");
    let mut scopes: Vec<_> = RULES
        .iter()
        .map(|(name, says)| (scope(name), *says))
        .collect();
    scopes.sort_by_key(|(scope, _)| std::cmp::Reverse(scope.len()));
    scopes
});

/// The scopes around a place, each by what it leaves of the class.
pub(super) struct Around(Vec<Mark>);

#[derive(Clone, Copy, Default)]
struct Mark {
    class: Option<Class>,
    /// [`Says::Is`] changes nothing here.
    all: bool,
}

impl Around {
    /// The start of a line in these scopes.
    pub(super) fn new(scopes: &[Scope]) -> Self {
        let mut around = Self(Vec::with_capacity(scopes.len() + 16));
        for scope in scopes {
            around.push(*scope, None);
        }
        around
    }

    pub(super) fn class(&self) -> Option<Class> {
        self.0.last()?.class
    }

    pub(super) fn pop(&mut self) {
        self.0.pop();
    }

    /// Into a scope, whose text starts with the byte `first`.
    pub(super) fn push(&mut self, scope: Scope, first: Option<u8>) {
        let mut mark = self.0.last().copied().unwrap_or_default();
        let rule = SCOPES.iter().find(|(start, _)| start.is_prefix_of(scope));
        let is = match rule.map(|(_, says)| *says) {
            Some(Is(class)) => Some(class),
            Some(Operator) if first.is_some_and(|first| first.is_ascii_alphabetic()) => {
                Some(Keyword)
            }
            Some(Operator) => Some(Punctuation),
            Some(All(class)) => {
                let class = Some(class);
                mark = Mark { class, all: true };
                None
            }
            Some(Code) => {
                mark = Mark::default();
                None
            }
            None => None,
        };
        if let Some(class) = is.filter(|_| !mark.all) {
            mark.class = Some(match (mark.class, class) {
                (Some(Strong | StrongEmphasis), Emphasis)
                | (Some(Emphasis | StrongEmphasis), Strong) => StrongEmphasis,
                _ => class,
            });
        }
        self.0.push(mark);
    }
}
