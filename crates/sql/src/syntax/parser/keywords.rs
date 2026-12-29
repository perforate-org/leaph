//! The words that PostgreSQL gives a meaning, as `pg_get_keywords()` tells of them. Tools ask it for
//! which names they have to quote.

use std::sync::Arc;

use leaph_gql::Value;

use super::super::ast::{
    DerivedRows, Expr, ExprKind, Function, Name, Ordinality, Reach, Spelling, TableRef, TableSource,
};
use super::query::every_row_of;
use crate::error::Location;

/// The function that tells of them.
pub(super) const CALLED: &str = "pg_get_keywords";

/// The columns of what it gives.
const COLUMNS: [&str; 5] = ["word", "catcode", "barelabel", "catdesc", "baredesc"];

/// The words of one kind.
struct Words {
    /// The letter of the kind, and what it means.
    kind: (&'static str, &'static str),
    /// Whether a column is called one with no `AS` before it, and what that means.
    label: (bool, &'static str),
    /// Each, with a space between.
    all: &'static str,
}

/// That a word needs no `AS` before it.
const BARE: (bool, &str) = (true, "can be bare label");

/// That it needs one.
const AFTER_AS: (bool, &str) = (false, "requires AS");

/// Those of every kind, as PostgreSQL 16 has them.
const WORDS: &[Words] = &[
    Words {
        kind: ("U", "unreserved"),
        label: BARE,
        all: "abort absent absolute access action add admin after aggregate also alter always \
            asensitive assertion assignment at atomic attach attribute backward before begin \
            breadth by cache call called cascade cascaded catalog chain characteristics checkpoint \
            class close cluster columns comment comments commit committed compression configuration \
            conflict connection constraints content continue conversion copy cost csv cube current \
            cursor cycle data database deallocate declare defaults deferred definer delete \
            delimiter delimiters depends depth detach dictionary disable discard document domain \
            double drop each enable encoding encrypted enum escape event exclude excluding \
            exclusive execute explain expression extension external family finalize first following \
            force format forward function functions generated global granted groups handler header \
            hold identity if immediate immutable implicit import include including increment indent \
            index indexes inherit inherits inline input insensitive insert instead invoker \
            isolation json key keys label language large last leakproof level listen load local \
            location lock locked logged mapping match matched materialized maxvalue merge method \
            minvalue mode move name names new next nfc nfd nfkc nfkd no normalized nothing notify \
            nowait nulls object of off oids old operator option options ordinality others \
            overriding owned owner parallel parameter parser partial partition passing password \
            plans policy preceding prepare prepared preserve prior privileges procedural procedure \
            procedures program publication quote range read reassign recheck recursive ref \
            referencing refresh reindex relative release rename repeatable replace replica reset \
            restart restrict return returns revoke role rollback rollup routine routines rows rule \
            savepoint scalar schema schemas scroll search security sequence sequences serializable \
            server session set sets share show simple skip snapshot sql stable standalone start \
            statement statistics stdin stdout storage stored strict strip subscription support \
            sysid system tables tablespace temp template temporary text ties transaction transform \
            trigger truncate trusted type types uescape unbounded uncommitted unencrypted unknown \
            unlisten unlogged until update vacuum valid validate validator value version view views \
            volatile whitespace work wrapper write xml yes zone",
    },
    Words {
        kind: ("U", "unreserved"),
        label: AFTER_AS,
        all: "day filter hour minute month over second varying within without year",
    },
    Words {
        kind: ("C", "unreserved (cannot be function or type name)"),
        label: BARE,
        all: "between bigint bit boolean coalesce dec decimal exists extract float greatest grouping \
            inout int integer interval json_array json_arrayagg json_object json_objectagg least \
            national nchar none normalize nullif numeric out overlay position real row setof \
            smallint substring time timestamp treat trim values varchar xmlattributes xmlconcat \
            xmlelement xmlexists xmlforest xmlnamespaces xmlparse xmlpi xmlroot xmlserialize \
            xmltable",
    },
    Words {
        kind: ("C", "unreserved (cannot be function or type name)"),
        label: AFTER_AS,
        all: "char character precision",
    },
    Words {
        kind: ("T", "reserved (can be function or type name)"),
        label: BARE,
        all: "authorization binary collation concurrently cross current_schema freeze full ilike \
            inner is join left like natural outer right similar tablesample verbose",
    },
    Words {
        kind: ("T", "reserved (can be function or type name)"),
        label: AFTER_AS,
        all: "isnull notnull overlaps",
    },
    Words {
        kind: ("R", "reserved"),
        label: BARE,
        all: "all analyse analyze and any asc asymmetric both case cast check collate column \
            constraint current_catalog current_date current_role current_time current_timestamp \
            current_user default deferrable desc distinct do else end false foreign in initially \
            lateral leading localtime localtimestamp not null only or placing primary references \
            select session_user some symmetric system_user table then trailing true unique user \
            using variadic when",
    },
    Words {
        kind: ("R", "reserved"),
        label: AFTER_AS,
        all: "array as create except fetch for from grant group having intersect into limit offset on \
            order returning to union where window with",
    },
];

/// What [`CALLED`] gives.
pub(super) fn rows(at: Location) -> DerivedRows {
    let of = |kind| Expr { kind, at };
    let mut columns: [Vec<Value>; 5] = Default::default();
    for Words { kind, label, all } in WORDS {
        for word in all.split(' ') {
            let text = |text: &str| Value::Text(text.to_owned());
            let row = [
                text(word),
                text(kind.0),
                Value::Bool(label.0),
                text(kind.1),
                text(label.1),
            ];
            for (column, value) in columns.iter_mut().zip(row) {
                column.push(value);
            }
        }
    }
    let each = columns.map(|values| {
        let values = values.into_iter().map(|value| of(ExprKind::Literal(value)));
        let array = of(ExprKind::Array(values.collect()));
        Function::plain(at, Spelling::Call, "unnest", vec![array])
    });
    let first = TableRef {
        at,
        source: TableSource::Derived {
            rows: DerivedRows::Functions(each.into(), Ordinality::Plain),
            reach: Reach::Lateral,
            columns: COLUMNS.map(Name::quoted).into(),
        },
        alias: Some(CALLED.to_owned()),
    };
    DerivedRows::Query(Arc::from(every_row_of(first, at)))
}
