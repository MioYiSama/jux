//! Independent projections keep source offsets and sibling bodies out of inference.

use crate::{QueryEventKind, SourceDatabase, SourceFile};
use jux_stub::{DeclSourceMap, FileDeclShape};
use jux_syntax::{GreenNode, Parse, ParseMode};
use std::sync::Arc;

/// Parses the header without tokenizing statements a second time for declarations.
#[salsa::tracked]
pub fn parse_skeleton(db: &dyn SourceDatabase, file: SourceFile) -> Parse {
    let _span = jux_base::trace::span("salsa_query", "parse_skeleton");
    db.record_query_event(QueryEventKind::ParseSkeleton);
    jux_syntax::parse(file.text(db), ParseMode::Chameleon)
}

#[derive(PartialEq, Eq, Clone, Debug)]
struct Projections {
    shape: Arc<FileDeclShape>,
    map: Arc<DeclSourceMap>,
    bodies: Arc<[GreenNode]>,
}

#[salsa::tracked]
fn extract(db: &dyn SourceDatabase, file: SourceFile) -> Projections {
    let (shape, map, bodies) = jux_stub::extract(&parse_skeleton(db, file).syntax(), file.text(db));
    Projections {
        shape: Arc::new(shape),
        map: Arc::new(map),
        bodies: bodies.into(),
    }
}

/// The dependency firewall for cross-file semantic queries. No coordinates.
#[salsa::tracked(returns(deref))]
pub fn file_decl_shape(db: &dyn SourceDatabase, file: SourceFile) -> Arc<FileDeclShape> {
    let _span = jux_base::trace::span("salsa_query", "file_decl_shape");
    db.record_query_event(QueryEventKind::DeclShape);
    let Some(store) = db.stub_store() else {
        return Arc::clone(&extract(db, file).shape);
    };
    let content = file.content_digest(db);
    let channel = &file.view(db).config(db).spec_channel;
    if let Some(cached) = db
        .stub_pack(file.view(db))
        .and_then(|pack| pack.get(content))
        .or_else(|| store.load(content, channel))
    {
        return Arc::new(cached);
    }
    let result = Arc::clone(&extract(db, file).shape);
    // The cache is disposable: a read-only or full cache must not break analysis.
    let _ = store.save(content, channel, &result);
    result
}

/// Maps stable ordinals to positions in this revision. For presentation only.
#[salsa::tracked(returns(deref))]
pub fn file_source_map(db: &dyn SourceDatabase, file: SourceFile) -> Arc<DeclSourceMap> {
    db.record_query_event(QueryEventKind::SourceMap);
    Arc::clone(&extract(db, file).map)
}

/// Executable subtrees without their absolute positions.
#[salsa::tracked(returns(deref))]
pub fn file_body_greens(db: &dyn SourceDatabase, file: SourceFile) -> Arc<[GreenNode]> {
    Arc::clone(&extract(db, file).bodies)
}

/// One more equality barrier: a sibling edit changes the table, not this node.
#[salsa::tracked]
pub fn body_green(db: &dyn SourceDatabase, file: SourceFile, index: u32) -> Option<GreenNode> {
    file_body_greens(db, file).get(index as usize).cloned()
}
