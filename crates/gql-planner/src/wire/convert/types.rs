use leaph_gql::ast::{AggregateFunc, CmpOp, FixpointRows, Overriding, PathMode, Ranking, SetOp};
use leaph_gql::types::EdgeDirection;

use crate::plan::{KeyOrder, NameUse, PathEnds};

use super::PhysicalPlanWire;

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
#[rkyv(
    serialize_bounds(
        __S: rkyv::ser::Writer + rkyv::ser::Allocator,
        __S::Error: rkyv::rancor::Source,
    ),
    deserialize_bounds(__D::Error: rkyv::rancor::Source),
    bytecheck(bounds(
        __C: rkyv::validation::ArchiveContext,
        __C::Error: rkyv::rancor::Source,
    ))
)]
pub enum PlanOpWire {
    NodeScan {
        variable: String,
        label: Option<String>,
        property_projection: Option<Vec<String>>,
    },
    IndexScan {
        variable: String,
        property: String,
        value: ScanValueWire,
        cmp: CmpOp,
        property_projection: Option<Vec<String>>,
        /// Ordered-delivery intent (encoded-key delivery of this property, and which way);
        /// `None` keeps the unordered contract.
        ordered_by_sort: Option<(String, KeyOrder)>,
    },
    EdgeIndexScan {
        variable: String,
        property: String,
        value: ScanValueWire,
        cmp: CmpOp,
        property_projection: Option<Vec<String>>,
    },
    TextScan {
        variable: String,
        label: String,
        property: String,
        query: ScanValueWire,
        matching: TextMatchWire,
        mode: TextScanModeWire,
        property_projection: Option<Vec<String>>,
    },
    EdgeBindEndpoints {
        edge: String,
        near: String,
        far: String,
        direction: EdgeDirection,
        label: Option<String>,
        near_property_projection: Option<Vec<String>>,
        far_property_projection: Option<Vec<String>>,
        hop_aux_binding: Option<String>,
    },
    ConditionalIndexScan {
        candidates: Vec<ConditionalScanCandidateWire>,
        fallback_label: Option<String>,
        fallback_variable: String,
        property_projection: Option<Vec<String>>,
    },
    PropertyFilter {
        predicates: Vec<u32>,
        stage: usize,
    },
    Expand {
        src: String,
        edge: String,
        dst: String,
        direction: EdgeDirection,
        label: Option<String>,
        label_expr: Option<u32>,
        var_len: Option<VarLenSpecWire>,
        indexed_edge_equality: Option<(String, ScanValueWire)>,
        edge_inline_property_predicate: Option<EdgeInlinePropertyPredicateWire>,
        edge_inline_vector_predicate: Option<EdgeInlineVectorPredicateWire>,
        edge_property_projection: Option<Vec<String>>,
        dst_property_projection: Option<Vec<String>>,
        hop_aux_binding: Option<String>,
        emit_edge_binding: bool,
        near_group_var: Option<String>,
        far_group_var: Option<String>,
        path_var: Option<String>,
        emit_path_binding: bool,
        /// Ordered-delivery intent: deliver each source's edges in this edge property's order,
        /// and which way; `None` keeps the unordered contract.
        ordered_by: Option<(String, KeyOrder)>,
    },
    ExpandFilter {
        src: String,
        edge: String,
        dst: String,
        direction: EdgeDirection,
        label: Option<String>,
        label_expr: Option<u32>,
        var_len: Option<VarLenSpecWire>,
        indexed_edge_equality: Option<(String, ScanValueWire)>,
        edge_inline_property_predicate: Option<EdgeInlinePropertyPredicateWire>,
        edge_inline_vector_predicate: Option<EdgeInlineVectorPredicateWire>,
        dst_filter: Vec<u32>,
        edge_property_projection: Option<Vec<String>>,
        dst_property_projection: Option<Vec<String>>,
        hop_aux_binding: Option<String>,
        emit_edge_binding: bool,
        near_group_var: Option<String>,
        far_group_var: Option<String>,
        path_var: Option<String>,
        emit_path_binding: bool,
        /// Same as `Expand`'s.
        ordered_by: Option<(String, KeyOrder)>,
    },
    ShortestPath {
        src: String,
        dst: String,
        edge: String,
        path_var: Option<String>,
        emit_edge_binding: bool,
        emit_path_binding: bool,
        mode: ShortestModeWire,
        direction: EdgeDirection,
        label: Option<String>,
        label_expr: Option<u32>,
        var_len: Option<VarLenSpecWire>,
        cost: ShortestPathCostWire,
        path_mode: PathMode,
        near_group_var: Option<String>,
        far_group_var: Option<String>,
    },
    SearchPaths {
        src: String,
        dst: String,
        parts: Vec<SearchedPartWire>,
        path_var: Option<String>,
        emit_path_binding: bool,
        mode: ShortestModeWire,
        path_mode: PathMode,
    },
    Let {
        bindings: Vec<LetBindingWire>,
    },
    For {
        variable: String,
        list: u32,
        ordinality: Option<String>,
        offset_keyword: bool,
    },
    Filter {
        condition: u32,
    },
    Search {
        binding: String,
        provider: SearchProviderWire,
        output: SearchOutputWire,
    },
    CallProcedure {
        name: Vec<String>,
        args: Vec<u32>,
        yield_columns: Option<Vec<YieldColumnWire>>,
        optional: bool,
    },
    InlineProcedureCall {
        #[rkyv(omit_bounds)]
        sub_plan: Box<PhysicalPlanWire>,
        scope: InlineProcedureScopeWire,
        optional: bool,
    },
    Fixpoint {
        #[rkyv(omit_bounds)]
        first: Box<PhysicalPlanWire>,
        newest: String,
        #[rkyv(omit_bounds)]
        step: Box<PhysicalPlanWire>,
        kept: FixpointRows,
    },
    Aside {
        variable: String,
        #[rkyv(omit_bounds)]
        body: Box<PhysicalPlanWire>,
    },
    Current,
    Window {
        window: Vec<u8>,
        first: Option<(Ranking, u32)>,
    },
    UseGraph {
        graph_name: Vec<String>,
        #[rkyv(omit_bounds)]
        sub_plan: Option<Vec<PlanOpWire>>,
    },
    HashJoin {
        #[rkyv(omit_bounds)]
        left: Vec<PlanOpWire>,
        #[rkyv(omit_bounds)]
        right: Vec<PlanOpWire>,
        join_keys: Vec<String>,
    },
    CartesianProduct {
        #[rkyv(omit_bounds)]
        left: Vec<PlanOpWire>,
        #[rkyv(omit_bounds)]
        right: Vec<PlanOpWire>,
    },
    Aggregate {
        group_by: Vec<u32>,
        sets: Vec<Vec<u32>>,
        aggregates: Vec<AggregateSpecWire>,
    },
    Project {
        columns: Vec<ProjectColumnWire>,
        distinct: bool,
    },
    Sort {
        order_by: u32,
    },
    Limit {
        count: Option<u32>,
        offset: Option<u32>,
    },
    SetOperation {
        op: SetOp,
        #[rkyv(omit_bounds)]
        right: Box<PhysicalPlanWire>,
    },
    OptionalMatch {
        #[rkyv(omit_bounds)]
        sub_plan: Vec<PlanOpWire>,
    },
    Merge {
        by: MergeByWire,
        #[rkyv(omit_bounds)]
        matcher: Vec<PlanOpWire>,
        #[rkyv(omit_bounds)]
        on_match: Vec<PlanOpWire>,
        #[rkyv(omit_bounds)]
        on_create: Vec<PlanOpWire>,
    },
    SemiApply {
        source: String,
        #[rkyv(omit_bounds)]
        hops: Vec<SemiHopWire>,
        /// Interned terminal conjunct expressions.
        terminal_predicates: Vec<u32>,
        #[rkyv(omit_bounds)]
        sub_plan: Vec<PlanOpWire>,
    },
    IndexIntersection {
        variable: String,
        scans: Vec<IndexScanSpecWire>,
        property_projection: Option<Vec<String>>,
    },
    IndexUnion {
        variable: String,
        arms: Vec<IndexScanSpecWire>,
        property_projection: Option<Vec<String>>,
    },
    WorstCaseOptimalJoin {
        variables: Vec<String>,
        edges: Vec<WcojEdgeWire>,
    },
    TopK {
        order_by: u32,
        k: u32,
        offset: Option<u32>,
    },
    KeepBindings {
        bindings: Vec<String>,
    },
    DistinctEdges {
        edges: Vec<String>,
    },
    HopFilter {
        edge: String,
        hop: String,
        near: Option<String>,
        far: Option<String>,
        predicates: Vec<u32>,
    },
    DistinctNodes {
        start: String,
        edges: Vec<String>,
        ends: PathEnds,
    },
    Materialize {
        columns: Vec<ProjectColumnWire>,
        distinct: bool,
    },
    InsertVertex {
        variable: Option<String>,
        labels: Vec<String>,
        properties: Vec<PropertyAssignmentWire>,
        overriding: OverridingWire,
    },
    InsertEdge {
        variable: Option<String>,
        src: String,
        dst: String,
        direction: EdgeDirection,
        labels: Vec<String>,
        properties: Vec<PropertyAssignmentWire>,
        overriding: OverridingWire,
    },
    SetProperties {
        items: Vec<SetPlanItemWire>,
    },
    RemoveProperties {
        items: Vec<RemovePlanItemWire>,
    },
    DeleteVertex {
        variable: String,
    },
    DetachDeleteVertex {
        variable: String,
    },
    DeleteEdge {
        variable: String,
    },
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum SearchProviderWire {
    VectorIndex {
        index_name: Vec<String>,
        query: u32,
        text: Option<TextRetrieverWire>,
        limit: u32,
        filter: Option<u32>,
        rerank: Option<SearchRerankWire>,
        expand: Option<SearchExpandWire>,
    },
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct TextRetrieverWire {
    pub index_name: Vec<String>,
    pub query: u32,
    pub vector_weight: Option<u32>,
    pub text_weight: Option<u32>,
    pub fusion: Option<SearchFusionWire>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct SearchRerankWire {
    pub query: u32,
    pub property: String,
    pub weight: Option<u32>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct SearchExpandWire {
    pub binding: String,
    pub label: String,
    /// `0` when `HOPS` is absent.
    pub hops: u8,
    pub limit: u32,
    pub weights: Option<u32>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum SearchFusionWire {
    Rank,
    Score,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct SearchOutputWire {
    pub kind: SearchOutputKindWire,
    pub alias: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum SearchOutputKindWire {
    Score,
    Distance,
}

#[derive(Clone, Copy, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum PropertyMapWriteWire {
    Replace,
    Merge,
}

impl From<leaph_gql::ast::PropertyMapWrite> for PropertyMapWriteWire {
    fn from(write: leaph_gql::ast::PropertyMapWrite) -> Self {
        match write {
            leaph_gql::ast::PropertyMapWrite::Replace => Self::Replace,
            leaph_gql::ast::PropertyMapWrite::Merge => Self::Merge,
        }
    }
}

impl From<PropertyMapWriteWire> for leaph_gql::ast::PropertyMapWrite {
    fn from(write: PropertyMapWriteWire) -> Self {
        match write {
            PropertyMapWriteWire::Replace => Self::Replace,
            PropertyMapWriteWire::Merge => Self::Merge,
        }
    }
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum OverridingWire {
    Unsaid,
    System,
    User,
}

impl From<&Overriding> for OverridingWire {
    fn from(overriding: &Overriding) -> Self {
        match overriding {
            Overriding::Unsaid => Self::Unsaid,
            Overriding::System => Self::System,
            Overriding::User => Self::User,
        }
    }
}

impl From<&OverridingWire> for Overriding {
    fn from(overriding: &OverridingWire) -> Self {
        match overriding {
            OverridingWire::Unsaid => Self::Unsaid,
            OverridingWire::System => Self::System,
            OverridingWire::User => Self::User,
        }
    }
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum MergeByWire {
    Pattern,
    Skip(Vec<RowKeyWire>),
    Update(Vec<RowKeyWire>),
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct RowKeyWire {
    pub parts: Vec<KeyPartWire>,
    pub among: Option<u32>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum KeyPartWire {
    Property(String),
    Computed(u32),
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum InlineProcedureScopeWire {
    ImplicitAll,
    Explicit(Vec<String>),
}

// ════════════════════════════════════════════════════════════════════════════════
// Supporting wire types
// ════════════════════════════════════════════════════════════════════════════════

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
#[rkyv(
    serialize_bounds(
        __S: rkyv::ser::Writer + rkyv::ser::Allocator,
        __S::Error: rkyv::rancor::Source,
    ),
    deserialize_bounds(__D::Error: rkyv::rancor::Source),
    bytecheck(bounds(
        __C: rkyv::validation::ArchiveContext,
        __C::Error: rkyv::rancor::Source,
    )),
)]
pub enum ScanValueWire {
    /// Rkyv-encoded [`Value`].
    Literal(Vec<u8>),
    Parameter(String),
    /// Union of point probes (vertex `IN`-list anchor); each element encodes
    /// independently so a mixed literal/parameter list survives the wire.
    /// `omit_bounds` plus the explicit type-level bounds break the
    /// self-recursive bound cycle, mirroring the AST pool's treatment of
    /// recursive [`Expr`](leaph_gql::ast::Expr) fields.
    InList(#[rkyv(omit_bounds)] Vec<ScanValueWire>),
    /// Text prefix probe (vertex `STARTS WITH` anchor). The same
    /// `omit_bounds` treatment breaks the recursion through the boxed inner
    /// bound.
    TextPrefix(#[rkyv(omit_bounds)] Box<ScanValueWire>),
}

/// Wire form of [`crate::plan::TextMatch`].
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum TextMatchWire {
    Terms,
    Phrase,
}

/// Wire form of [`crate::plan::TextTopkRank`]: the barrier ranking contract.
/// The variants drop the plan-side `Score` prefix (`TextTopkRank` already
/// carries the context); the encode/decode arms map them explicitly.
/// Old bytes (without this field) are rejected at decode — pre-production
/// formats bump cleanly with no compatibility shim.
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum TextTopkRankWire {
    DescNullsLast,
    AscNullsLast,
    AscNullsFirst,
}

/// Wire form of [`crate::plan::TextScanMode`].
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum TextScanModeWire {
    Threshold {
        cmp: CmpOp,
        bound: ScanValueWire,
    },
    TopK {
        limit: ScanValueWire,
        rank: TextTopkRankWire,
    },
    /// Wire form of [`crate::plan::TextScanMode::ThresholdTopK`] (plan 0329 compound
    /// lowering): threshold + top-k fused into one scan.
    ThresholdTopK {
        cmp: CmpOp,
        bound: ScanValueWire,
        limit: ScanValueWire,
        rank: TextTopkRankWire,
    },
}

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct EdgeInlinePropertyPredicateWire {
    pub op: u8,
    pub value: ScanValueWire,
}

/// Wire form of one [`leaph_gql_planner::plan::SemiHop`] ([ADR 0082]).
#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct SemiHopWire {
    pub edge_label: String,
    pub direction: EdgeDirection,
    pub dst_variable: String,
    pub dst_label: String,
}

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct EdgeInlineVectorPredicateWire {
    pub metric: u8,
    pub query: ScanValueWire,
    pub op: u8,
    pub threshold: ScanValueWire,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct PropertyAssignmentWire {
    pub name: String,
    pub value: u32,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum SetPlanItemWire {
    Property {
        variable: String,
        property: String,
        value: u32,
    },
    AllProperties {
        variable: String,
        value: u32,
        write: PropertyMapWriteWire,
    },
    Label {
        variable: String,
        label: String,
    },
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum RemovePlanItemWire {
    Property { variable: String, property: String },
    Label { variable: String, label: String },
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct ProjectColumnWire {
    pub expr: u32,
    pub alias: Option<String>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct AggregateSpecWire {
    pub func: AggregateFunc,
    pub expr: Option<u32>,
    pub expr2: Option<u32>,
    pub distinct: bool,
    pub filter: Option<u32>,
    pub order_by: Option<u32>,
    pub alias: Option<String>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct ConditionalScanCandidateWire {
    pub param_name: String,
    pub property: String,
    pub variable: String,
    pub cmp: CmpOp,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct IndexScanSpecWire {
    pub property: String,
    pub value: ScanValueWire,
    pub cmp: CmpOp,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WcojEdgeWire {
    pub src: String,
    pub dst: String,
    pub variable: String,
    pub label: Option<String>,
    pub label_expr: Option<u32>,
    pub direction: EdgeDirection,
    pub var_len: Option<VarLenSpecWire>,
    pub indexed_edge_equality: Option<(String, ScanValueWire)>,
    pub dst_filter: Vec<u32>,
    pub hop_aux_binding: Option<String>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct YieldColumnWire {
    pub name: String,
    pub alias: Option<String>,
}

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum ShortestPathCostWire {
    HopCount,
    EdgeCostExpr { edge_var: String, expr: u32 },
}

/// Wire image of [`SearchedPart`].
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct SearchedPartWire {
    pub edge: SearchedNameWire,
    pub direction: EdgeDirection,
    pub label: Option<String>,
    pub label_expr: Option<u32>,
    pub var_len: Option<VarLenSpecWire>,
    pub near_group_var: Option<SearchedNameWire>,
    pub far_group_var: Option<SearchedNameWire>,
    pub hop_filter: Vec<u32>,
    pub node: SearchedNameWire,
    pub node_filter: Vec<u32>,
}

/// Wire image of [`SearchedName`]: the name, and what it is for.
pub(super) type SearchedNameWire = (String, NameUse);

#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct LetBindingWire {
    pub variable: String,
    pub value: u32,
}

/// Wire image of [`VarLenSpec`] (copy type).
#[derive(Clone, Copy, Debug, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct VarLenSpecWire {
    pub min: u64,
    pub max: Option<u64>,
}

/// Wire image of [`ShortestMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum ShortestModeWire {
    AnyShortest,
    AllShortest,
    ShortestK(u64),
    ShortestKGroup(u64),
}
