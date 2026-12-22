//! Lists of strings with attached data. Replaces `git/string-list.h`.

#[derive(Clone, Debug)]
pub struct StringListItem<T = ()> {
    pub string: String,
    pub util: T,
}

pub type StringList<T = ()> = Vec<StringListItem<T>>;
