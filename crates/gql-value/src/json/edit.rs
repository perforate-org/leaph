//! Documents made from others, by the rules of `PostgreSQL`.

use super::{Fields, Items, Json, JsonRef, Node, NotJson};

/// What [`JsonRef::set`] does where there is nothing yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is nothing else to do")]
pub enum Absent {
    /// It adds the value.
    Made,
    /// It leaves the document as it is.
    Left,
}

/// Where [`JsonRef::insert`] puts a value beside another of an array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other side")]
pub enum Beside {
    /// Before it.
    Before,
    /// After it.
    After,
}

/// What takes the place of a value at the end of a path.
#[derive(Clone, Copy)]
enum Edit<'a> {
    Set(JsonRef<'a>, Absent),
    Insert(JsonRef<'a>, Beside),
    Delete,
}

impl JsonRef<'_> {
    /// What lies at the end of `path`, whose parts are the keys of objects, or the places of
    /// arrays as [`Self::item`] counts them.
    #[must_use]
    pub fn at<'p>(self, path: impl IntoIterator<Item = &'p str>) -> Option<Self> {
        path.into_iter().try_fold(self, |whole, part| {
            whole
                .field(part)
                .or_else(|| part.parse().ok().and_then(|place| whole.item(place)))
        })
    }

    /// Whether it has all that `other` has: every field, with a value that has all that the
    /// other's has, and every value of an array, wherever it is and however often. An array has
    /// a string, a number or a truth value that is one of its values.
    #[must_use]
    pub fn contains(self, other: Self) -> bool {
        if let Node::Array(mut items) = self.node()
            && !matches!(other.node(), Node::Array(_) | Node::Object(_))
        {
            return items.any(|item| item == other);
        }
        self.has(other)
    }

    fn has(self, other: Self) -> bool {
        match (self.node(), other.node()) {
            (Node::Object(_), Node::Object(mut wanted)) => {
                wanted.all(|(key, wanted)| self.field(key).is_some_and(|value| value.has(wanted)))
            }
            (Node::Array(items), Node::Array(mut wanted)) => {
                wanted.all(|wanted| items.clone().any(|item| item.has(wanted)))
            }
            _ => self == other,
        }
    }

    /// Whether `key` is that of a field of it, one of its strings, or the string that it is.
    #[must_use]
    pub fn has_key(self, key: &str) -> bool {
        match self.node() {
            Node::Object(_) => self.field(key).is_some(),
            Node::Array(mut items) => items.any(|item| item.is_text(key)),
            Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_) => self.is_text(key),
        }
    }

    fn is_text(self, text: &str) -> bool {
        matches!(self.node(), Node::Text(found) if found == text)
    }

    /// The fields of it and of `other`, which wins where both have one; or, unless both are
    /// objects, the values of both, where what is no array is the only one of its own.
    ///
    /// # Errors
    ///
    /// [`NotJson::TooDeep`].
    pub fn concat(self, other: Self) -> Result<Json, NotJson> {
        if let (Node::Object(fields), Node::Object(others)) = (self.node(), other.node()) {
            return Json::object(fields.chain(others));
        }
        Json::array(self.items().chain(other.items()))
    }

    fn items(self) -> impl Iterator<Item = Self> {
        let (one, many) = match self.node() {
            Node::Array(items) => (None, Some(items)),
            _ => (Some(self), None),
        };
        one.into_iter().chain(many.into_iter().flatten())
    }

    /// It without the field `key`, or without the strings `key` if it is an array. `None` if it
    /// is neither.
    #[must_use]
    pub fn without_key(self, key: &str) -> Option<Json> {
        match self.node() {
            Node::Object(fields) => Json::object(fields.filter(|(found, _)| *found != key)).ok(),
            Node::Array(items) => Json::array(items.filter(|item| !item.is_text(key))).ok(),
            Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_) => None,
        }
    }

    /// It without the value at `place`, as [`Self::item`] counts them. `None` if it is no array.
    #[must_use]
    pub fn without_item(self, place: i64) -> Option<Json> {
        let Node::Array(items) = self.node() else {
            return None;
        };
        let place = found(&items, place);
        let rest = items.enumerate().filter(|(at, _)| Some(*at) != place);
        Json::array(rest.map(|(_, item)| item)).ok()
    }

    /// It without what lies at the end of `path`.
    ///
    /// # Errors
    ///
    /// [`NotJson::Malformed`] if a part of the path that is to be the place of an array is no
    /// number.
    pub fn without(self, path: &[&str]) -> Result<Json, NotJson> {
        self.edited(path, Edit::Delete)
    }

    /// It with `value` at the end of `path`. Of what lies before the end, all has to be there: it
    /// is the same if something is not. A place before the first value of an array is before all
    /// of them, and one after the last is after all of them.
    ///
    /// # Errors
    ///
    /// [`NotJson::TooDeep`], or [`NotJson::Malformed`] if a part of the path that is to be the
    /// place of an array is no number.
    pub fn set(self, path: &[&str], value: JsonRef<'_>, absent: Absent) -> Result<Json, NotJson> {
        self.edited(path, Edit::Set(value, absent))
    }

    /// It with `value` at the end of `path`, beside what is there in an array, and as
    /// [`Self::set`] adds it where nothing is.
    ///
    /// # Errors
    ///
    /// [`NotJson::TooDeep`], [`NotJson::Taken`] if an object has the field already, or
    /// [`NotJson::Malformed`] if a part of the path that is to be the place of an array is no
    /// number.
    pub fn insert(
        self,
        path: &[&str],
        value: JsonRef<'_>,
        beside: Beside,
    ) -> Result<Json, NotJson> {
        self.edited(path, Edit::Insert(value, beside))
    }

    /// It without the fields that are `null`, of each object in it.
    ///
    /// # Errors
    ///
    /// None but what a document that is kept cannot have.
    pub fn without_nulls(self) -> Result<Json, NotJson> {
        match self.node() {
            Node::Object(fields) => {
                let kept = fields.filter(|(_, value)| !matches!(value.node(), Node::Null));
                let kept = kept.map(|(key, value)| Ok((key, value.without_nulls()?)));
                let kept = kept.collect::<Result<Vec<_>, NotJson>>()?;
                Json::object(kept.iter().map(|(key, value)| (*key, value.root())))
            }
            Node::Array(items) => {
                let items = items.map(Self::without_nulls);
                let items = items.collect::<Result<Vec<_>, _>>()?;
                Json::array(items.iter().map(Json::root))
            }
            Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_) => Ok(self.to_json()),
        }
    }

    fn edited(self, path: &[&str], edit: Edit<'_>) -> Result<Json, NotJson> {
        let Some((part, rest)) = path.split_first() else {
            return Ok(self.to_json());
        };
        match self.node() {
            Node::Object(fields) => with_field(self, fields, (part, rest), edit),
            Node::Array(items) => with_item(items, (part, rest), edit),
            Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_) => Ok(self.to_json()),
        }
    }

    /// What `edit` makes of it at the end of `rest`; nothing if it is deleted.
    fn replaced(self, rest: &[&str], edit: Edit<'_>) -> Result<Option<Json>, NotJson> {
        Ok(match edit {
            _ if !rest.is_empty() => Some(self.edited(rest, edit)?),
            Edit::Set(value, _) => Some(value.to_json()),
            // An array has room for both, see `with_item`.
            Edit::Insert(..) => return Err(NotJson::Taken),
            Edit::Delete => None,
        })
    }
}

/// The value that `edit` adds after a path that ends here.
const fn made<'a>(rest: &[&str], edit: Edit<'a>) -> Option<JsonRef<'a>> {
    match edit {
        Edit::Set(value, Absent::Made) | Edit::Insert(value, _) if rest.is_empty() => Some(value),
        Edit::Set(..) | Edit::Insert(..) | Edit::Delete => None,
    }
}

/// The place in `items` that `place` counts from its start or back from its end.
fn found(items: &Items<'_>, place: i64) -> Option<usize> {
    let count = items.clone().count();
    let from_start = usize::try_from(place).ok();
    let place = from_start.or_else(|| {
        let back = usize::try_from(place.unsigned_abs()).ok()?;
        count.checked_sub(back)
    });
    place.filter(|place| *place < count)
}

fn with_field(
    whole: JsonRef<'_>,
    fields: Fields<'_>,
    (key, rest): (&str, &[&str]),
    edit: Edit<'_>,
) -> Result<Json, NotJson> {
    let Some(value) = whole.field(key) else {
        let made = made(rest, edit).map(|value| (key, value));
        return Json::object(fields.chain(made));
    };
    let replaced = value.replaced(rest, edit)?;
    let others = fields.filter(|(found, _)| *found != key);
    Json::object(others.chain(replaced.as_ref().map(|value| (key, value.root()))))
}

fn with_item(
    items: Items<'_>,
    (place, rest): (&str, &[&str]),
    edit: Edit<'_>,
) -> Result<Json, NotJson> {
    let place: i64 = place.parse().map_err(|_| NotJson::Malformed)?;
    let Some(place_found) = found(&items, place) else {
        let made = made(rest, edit);
        let (before, after) = if place < 0 {
            (made, None)
        } else {
            (None, made)
        };
        return Json::array(before.into_iter().chain(items).chain(after));
    };
    let mut kept = Vec::new();
    for (at, item) in items.enumerate() {
        match edit {
            _ if at != place_found => kept.push(item.to_json()),
            Edit::Insert(value, beside) if rest.is_empty() => kept.extend(match beside {
                Beside::Before => [value.to_json(), item.to_json()],
                Beside::After => [item.to_json(), value.to_json()],
            }),
            edit => kept.extend(item.replaced(rest, edit)?),
        }
    }
    Json::array(kept.iter().map(Json::root))
}
