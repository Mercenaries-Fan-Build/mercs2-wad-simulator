//! `exemap` — identify a Mercenaries 2 executable and check it against its code layout.
//!
//! ```text
//! exemap identify <exe>
//! exemap check <exe> --reference <layout-reference-exe>
//! exemap xex <xex> --key retail|devkit --out <pe>
//! exemap ghidra-pe <pe> --out <pe>
//! exemap starts <image> --out <list>
//! exemap derive <image_id> --from <container> --out <image>
//! exemap imports <image_id> --from <container> --exports <dir>
//! exemap rtti <image> --out <tsv>
//! exemap luareg <image> --out <tsv>
//! exemap corpus-derive <corpus_id> <wad> --from <container> --work <dir>
//! exemap lua-scripts <wad> [--dump <dir>]
//! exemap lua-index <corpus_id> --wad <file>... --out <tsv>
//! exemap lua-pair <a.tsv> <b.tsv> --out <tsv>
//! exemap lua-link <index.tsv> <image.luareg.tsv> --out <tsv>
//! exemap match <image_a> <image_b> --exports <dir> --evidence <list> --out <tsv> --conflicts <tsv>
//! exemap slots <image_id> --image <exe> --functions <jsonl> --exports <dir> [--object-cap <bytes>] --out <tsv>
//! exemap facts <image_id> --image <exe> --functions <jsonl> --exports <dir> [--object-cap <bytes>] [--only <function>]... --out <jsonl>
//! exemap translate <image> <address> --to <image> --matches <dir>
//! exemap coverage --matches <dir> --out <tsv> --contradictions <tsv>
//! exemap lineages --functions <dir> --matches <dir> --out <tsv>
//! exemap annotate <image_id> --functions <jsonl> --exports <dir> --matches <dir> --out <jsonl>
//! exemap seeds <image_id> --functions <jsonl> --exports <dir> --out <starts> --names <tsv>
//! exemap hash-sites <image_id> --functions <jsonl> --image <file> --names <json>... --out <jsonl>
//! exemap hash-join <image_id>... --hashes <dir> --annotations <dir> --candidates <tsv> --cracks <tsv>
//! exemap lua-calls --functions <dir> --image <image_id>=<file>... --out <tsv>
//! exemap binding-args <image_id> --functions <jsonl> --luareg <tsv> --out <tsv>
//! exemap port-index --crates <dir> --functions <jsonl> --image <exe> --out <tsv>
//! exemap port-diff --base <tsv> --tip <tsv> [--accepted <tsv>] --out <tsv>
//! exemap reach --functions <jsonl> --image <exe> --rtti <tsv> --luareg <tsv> --links <tsv> --tables <tsv> --port-index <tsv> --classification <csv> --systems <json> --runs <dir> [--runtime-image <image.bin>]... [--root <label=0xVA>]... [--carry-from <pairs>] [--hits-from <pairs>] --out <tsv> --holes <tsv> --residue <tsv> --frontier <tsv> --seeds <txt> --seed-evidence <tsv> [--seed-refused <tsv>] --unread-slots <tsv> --control <tsv> [--object-cap <bytes>] [--created <txt> --created-kinds <tsv> --created-bad <tsv>] [--before-functions <jsonl> --fragments <tsv>]
//! exemap reach-compare --a-reach <tsv> --b-reach <tsv> --a-seeds <tsv> --b-seeds <tsv> --a-image <exe> --b-image <exe> --pairs <match tsv> --out-classes <tsv> --out-seeds <tsv>
//! ```
//!
//! `reach` walks the image from its entry point and the bindings the shipped scripts look up, and
//! classes every function reached, address-taken or unreferenced; it joins the systems and the port
//! index, and lists each function a rig capture ran that the walk did not reach (`mercs2_exemap::reach`).
//!
//! `port-index` lists every place the game crates' Rust names an address of the image (cites, code,
//! unported, stand-in), with the function it falls in (`mercs2_exemap::portindex`).
//!
//! `port-diff` lists the stand-in and unported sites a tip's port index adds to and removes from its
//! base's, and fails when it adds a stand-in the accepted table does not hold (`mercs2_exemap::portdiff`).
//!
//! `binding-args` lists the arguments each Lua binding of an image reads: its stack position in the call
//! that gives every argument, and what it takes, through the argument readers of `data/lua_readers.tsv`
//! (`mercs2_exemap::bindingargs`).
//!
//! `lua-calls` lists every call each image's code makes to a Lua script function by name, with the
//! module hash and the name it passes (`mercs2_exemap::luacalls`); every image of
//! `data/lua_callers.tsv` must be given.
//!
//! `hash-sites` and `hash-join` build the reverse map of `pandemic_hash_m2` constants: every site of
//! every constant with its role, the hash tables of the data sections, the consumers that take
//! hashes, and the names the code around each unknown one proves (`mercs2_exemap::hashsites`,
//! `mercs2_exemap::hashjoin`).
//!
//! `annotate` reads the image's Ghidra functions export (`<image_id>.functions.jsonl`), its rtti,
//! luareg and (for an image whose chain unpacks a XEX or a PS3 SELF) imports exports, and the match
//! graph, and writes one JSON line per function: every name with its source, and every agreed
//! translation to another graph image. It fails on a functions file that is truncated, of another
//! image or of other bytes than images.tsv's, and on any contradicted translation, listing each
//! (`mercs2_exemap::annotate`).
//!
//! `imports` rebuilds an images.tsv image and writes its imports to `<dir>/<image_id>.imports.tsv`,
//! which FnMnemonicSig reads as its imports sidecar. The header line names the format:
//!
//! * an image whose derivation chain has one `xex:` step (Xbox 360): header
//!   `address\tkind\tlibrary\tordinal\tname`, one row per record of the XEX's import libraries
//!   optional header (`0x000103FF`), in header order: the record's virtual address (`0x%08x`),
//!   `function` (a type-1 stub) or `variable` (a type-0 slot), the library name, the ordinal
//!   (decimal) and the export's name from `data/xbox_exports.tsv` (Xenia's export tables). Every
//!   record's word in the image must be `type << 24 | library_index << 16 | ordinal` with type 0 or
//!   1 and the library's own header index, and every function stub must end `mtctr r11; bctr`
//!   (`mercs2_exemap::xbox::import_records`); a library and ordinal the table does not list, or a
//!   function record whose export the table lists as a variable, is an error
//!   (`mercs2_exemap::xbox::imports_tsv`);
//! * an image whose chain ends in its one `unself:` step (PS3): header
//!   `address\tkind\tlibrary\tfnid\tname\tstub`, one row per function import of the ELF's PRX
//!   import table, ascending by stub address: the code stub's address (`0x%08x`), `function`, the
//!   library name, the FNID (8 lowercase hex digits), the function's name and the stub's bytes
//!   (lowercase hex, so its length gives the stub size). Every stub must be the 32-byte PRX stub
//!   form and load the slot of exactly one function import, and the stubs must fill their
//!   executable section; a library with variable or TLS imports is an error
//!   (`mercs2_exemap::prx::prx_imports`). The name is the one of `data/ps3_fnid_names.tsv` whose
//!   hash is the FNID, or the module-level NID of `data/ps3_fixed_nids.tsv`; an FNID with neither
//!   is an error listing every unnamed FNID by library (`mercs2_exemap::prx::prx_imports_tsv`).
//!
//! An image whose chain has neither step (every PC image), or both, is an error.
//!
//! Exit status: 0 on success; 1 on an unknown build, an unexpected difference, or an input the
//! command cannot handle; 2 when a file cannot be read or written.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mercs2_exemap::starts::{function_starts, Source};
use mercs2_exemap::xbox::{ghidra_pe, unpack_xex, XexKey};
use mercs2_exemap::{identify_in, membership, Catalogue};

#[derive(Parser)]
#[command(name = "exemap", version, about = "Identify a Mercenaries 2 executable and check its layout membership")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the build id of an executable, found by its sha256.
    Identify { exe: PathBuf },
    /// Print the build id, its layout, and every overlay that separates it from the layout reference.
    Check {
        exe: PathBuf,
        /// The layout's reference build (builds.tsv names it per layout in layouts.tsv).
        #[arg(long)]
        reference: PathBuf,
    },
    /// Recover the PE image from an Xbox 360 XEX2 file.
    Xex {
        xex: PathBuf,
        /// Key-encryption key that wraps the session key: retail or devkit.
        #[arg(long)]
        key: XexKey,
        #[arg(long)]
        out: PathBuf,
    },
    /// Rewrite an Xbox 360 PE image's section headers to its RVA layout.
    GhidraPe {
        pe: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the function starts of an Xbox 360 PE (.pdata) or PS3 ELF (.opd), one hex VA per line.
    Starts {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Rebuild a console image from its original container (images.tsv chain), checking every sha256.
    Derive {
        image_id: String,
        /// The first file of the image's chain: a disc image, XEX, SELF or PSN package.
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write <exports>/<image_id>.imports.tsv: one row per XEX import record (address, function or
    /// variable, library, ordinal, name) of an images.tsv image whose chain unpacks a XEX, or one
    /// row per PRX function import (stub address, function, library, FNID, name, stub bytes) of an
    /// image whose chain ends unpacking a PS3 SELF.
    Imports {
        image_id: String,
        /// The first file of the image's chain: a disc image, XEX, SELF or PSN package.
        #[arg(long)]
        from: PathBuf,
        /// The exports directory the file is written to.
        #[arg(long)]
        exports: PathBuf,
    },
    /// Write the vtables recovered from the image's C++ type information (MSVC or Itanium), one
    /// row per slot.
    Rtti {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the Lua C-function registration tables (luaL_Reg), one row per entry.
    Luareg {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Rebuild one wads.tsv WAD from its original container, checking every sha256.
    CorpusDerive {
        corpus_id: String,
        wad: String,
        /// The first file of the WAD's chain (an archive, package or disc image).
        #[arg(long)]
        from: PathBuf,
        /// Work directory for the files each step writes; the WAD is left in it.
        #[arg(long)]
        work: PathBuf,
    },
    /// List every Lua script container of a WAD (PC, Xbox 360 or PS3): block, entry, name hash and
    /// each descriptor's tag and size, one row per container.
    LuaScripts {
        wad: PathBuf,
        /// Also write each descriptor body to `<dir>/<block>_<entry>_<name_hash>.<tag>`.
        #[arg(long)]
        dump: Option<PathBuf>,
    },
    /// Write one row per Lua function of a corpora.tsv corpus, from its WAD files (each matched
    /// to wads.tsv by sha256; every WAD of the corpus must be given).
    LuaIndex {
        corpus_id: String,
        #[arg(long = "wad", required = true)]
        wads: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Pair the Lua functions of two lua-index exports by content, one row per pair or unpaired
    /// function, with a count per class.
    LuaPair {
        a: PathBuf,
        b: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Link every Namespace.Name lookup of a lua-index export to the native function the image's
    /// luareg export registers under that name, one row per lookup.
    LuaLink {
        index: PathBuf,
        luareg: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Match the functions of two images.tsv images from their exports (<id>.rtti.tsv,
    /// <id>.luareg.tsv and, for bytes/string/callee evidence, <id>.fnsig.json).
    Match {
        image_a: String,
        image_b: String,
        #[arg(long)]
        exports: PathBuf,
        /// Comma-separated: vtable, lua, table (needs <id>.tables.tsv), bytes, string, callee.
        #[arg(long)]
        evidence: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        conflicts: PathBuf,
    },
    /// Translate a function address of one image to another along every path of the match graph
    /// (a directory of `match` outputs); fails when the paths disagree or none answers.
    Translate {
        image: String,
        /// 0x-prefixed hex function address in `image`.
        address: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        matches: PathBuf,
    },
    /// Join the functions of every build by the accepted pairs of a matches directory into lineages:
    /// one row per function, and a contradictions file (`<out stem>.contradictions.tsv`) for each
    /// lineage holding two functions of one build (`mercs2_exemap::lineages`).
    Lineages {
        /// The directory of functions exports (<image_id>.functions.jsonl), one per build.
        #[arg(long)]
        functions: PathBuf,
        /// A directory of `match` outputs.
        #[arg(long)]
        matches: PathBuf,
        /// A reviewed list of pairs to leave out: each names a pair whose address is no function of
        /// its export (`image_a function_a image_b function_b evidence reason`). Every pair of the
        /// matches that names no function must be listed, and every listed pair must be one of them.
        #[arg(long)]
        refused: Option<PathBuf>,
        /// Joined pairs of `propose-accept` (its `joined.tsv`), joined with the matches; `joined_by` says `proposed`
        /// for them. Repeat for each file.
        #[arg(long = "proposed")]
        proposed: Vec<PathBuf>,
        /// The reviewed list. Fails, and writes nothing, when a pair it marks `refused` or `open` shares a lineage in the
        /// join. Needs `--pc-image`.
        #[arg(long)]
        reviewed: Option<PathBuf>,
        /// The image of the PC build the reviewed list names (`pc-v10`).
        #[arg(long)]
        pc_image: Option<String>,
        /// The lineages TSV written; the contradictions beside it.
        #[arg(long)]
        out: PathBuf,
    },
    /// Propose matches between two builds from the order of their known matches, and measure the error
    /// on held-out known matches, writing the tables to a directory; see `mercs2_exemap::propose`.
    Propose {
        /// The first build's functions export (<image_id>.functions.jsonl); its image is the known file's image_a.
        #[arg(long)]
        pc_functions: PathBuf,
        /// The first build's hash-sites file (<image_id>.hashes.jsonl): its strings and constants.
        #[arg(long)]
        pc_hashes: PathBuf,
        /// The second build's functions export; its image is the known file's image_b.
        #[arg(long)]
        x_functions: PathBuf,
        /// The second build's hash-sites file.
        #[arg(long)]
        x_hashes: PathBuf,
        /// The `match` output of the two builds (its accepted pairs are the known matches).
        #[arg(long)]
        known: PathBuf,
        /// The reviewed refused list of `exemap lineages` (known pairs naming no function are left out).
        #[arg(long)]
        refused: Option<PathBuf>,
        /// Hold-outs of one fifth of the known matches, each grown round by round.
        #[arg(long, default_value_t = 10)]
        holdouts: usize,
        /// The offsets reading the shape witness uses: `typed` or `rough` (see `propose::offsets`).
        #[arg(long)]
        source: String,
        /// Diagnostic control: switch the shape witness off (no floor passes), so the run is the round-3 rule
        /// on the same hold-outs. Not for a result.
        #[arg(long)]
        no_shape: bool,
        /// The directory the tables are written into.
        #[arg(long)]
        out_dir: PathBuf,
    },
    /// Judge the accepted pairs of several `propose` runs against each other through `lineages.tsv`: a function
    /// accepted against two builds puts its partners in one lineage (`mercs2_exemap::propose::cross`).
    ProposeCross {
        /// A `propose` run folder, named `<pc>__<x>`; repeat for each run.
        #[arg(long = "run", required = true)]
        runs: Vec<PathBuf>,
        /// The lineages TSV (`exemap lineages` output).
        #[arg(long)]
        lineages: PathBuf,
        /// The cross-build rows written.
        #[arg(long)]
        out: PathBuf,
        /// The strict pairs written: one row per PC function and Xbox build (`propose::cross::strict`).
        #[arg(long)]
        strict: PathBuf,
    },
    /// Decide which strict proposed pairs join the lineages and which are held back, each with its reason
    /// (`mercs2_exemap::accept`). Writes `joined.tsv` (for `exemap lineages --proposed`) and `held.tsv`.
    ProposeAccept {
        /// The strict file of `propose-cross --strict`.
        #[arg(long)]
        strict: PathBuf,
        /// The functions exports (<image_id>.functions.jsonl) of the PC build and the Xbox builds.
        #[arg(long)]
        functions: PathBuf,
        /// The hash-sites files (<image_id>.hashes.jsonl) of the same builds.
        #[arg(long)]
        hashes: PathBuf,
        /// The reviewed list (`crates/mercs2_exemap/data/reviewed_proposals.tsv`).
        #[arg(long)]
        reviewed: PathBuf,
        /// The offsets reading the shape witness uses, as the runs used it: `typed` or `rough`.
        #[arg(long)]
        source: String,
        /// A matches directory whose known pairs between the PC build and the Xbox builds get the same rules, to
        /// measure what the rules cost on the known matches.
        #[arg(long)]
        known: Option<PathBuf>,
        /// The reviewed refused list of `exemap lineages`: known pairs it holds are left out of the measure, as
        /// the join leaves them out. Needed with `--known`.
        #[arg(long)]
        refused: Option<PathBuf>,
        /// The directory the joined and held files are written into.
        #[arg(long)]
        out_dir: PathBuf,
    },
    /// Read the PS3 and Xbox partners that PC functions give each other, through the `propose` runs: the
    /// support, contradiction and silence of each such pair (`mercs2_exemap::propose::crosscheck`).
    ProposeCrossCheck {
        /// The PS3 build's functions export and hash-sites file, and its image id.
        #[arg(long)]
        ps3_functions: PathBuf,
        #[arg(long)]
        ps3_hashes: PathBuf,
        #[arg(long)]
        ps3_build: String,
        /// The Xbox build's functions export and hash-sites file, and its image id.
        #[arg(long)]
        xbox_functions: PathBuf,
        #[arg(long)]
        xbox_hashes: PathBuf,
        #[arg(long)]
        xbox_build: String,
        /// A `propose` run folder, named `<pc>__<x>`; repeat for each run.
        #[arg(long = "run", required = true)]
        runs: Vec<PathBuf>,
        /// The offsets reading the shapes are weighted under: `typed` or `rough`.
        #[arg(long)]
        source: String,
        /// The rows written.
        #[arg(long)]
        out: PathBuf,
    },
    /// Translate every function of every image in the match graph to every other image: counts per
    /// image pair, and every contradiction; fails when there is a contradiction.
    Coverage {
        #[arg(long)]
        matches: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        contradictions: PathBuf,
    },
    /// Write one JSON line per function of an image's Ghidra functions export: every name it
    /// carries (Ghidra, rtti, luareg, imports) with its source, and its agreed translation to every
    /// other image of the match graph; fails on any contradicted translation.
    Annotate {
        image_id: String,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The exports directory holding <image_id>.rtti.tsv, .luareg.tsv and .imports.tsv.
        #[arg(long)]
        exports: PathBuf,
        /// A directory of `match` outputs.
        #[arg(long)]
        matches: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the seed starts of an image: every rtti or luareg target that is not a function of its
    /// Ghidra functions export, as a CreateFunctions.java start list, with a names TSV for review.
    Seeds {
        image_id: String,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The exports directory holding <image_id>.rtti.tsv, .luareg.tsv and .imports.tsv.
        #[arg(long)]
        exports: PathBuf,
        /// The start list written: one hex VA per line, no 0x.
        #[arg(long)]
        out: PathBuf,
        /// The names TSV written: va, source, name, detail.
        #[arg(long)]
        names: PathBuf,
    },
    /// Write one JSON line per 32-bit constant of an image's decompiled code (with every site and
    /// its role), per hash table in its data sections, and per function with a site or a table
    /// reference (its strings, callers and callees); see `mercs2_exemap::hashsites`.
    HashSites {
        image_id: String,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The image file itself (sha256 checked against images.tsv).
        #[arg(long)]
        image: PathBuf,
        /// A rainbow-table JSON file; repeat for each.
        #[arg(long = "names", required = true)]
        names: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Join hash-sites outputs of several images through their annotations: consumer groups,
    /// hash candidates and the names their code context proves; see `mercs2_exemap::hashjoin`.
    HashJoin {
        /// The images joined; each needs <hashes>/<id>.hashes.jsonl and <annotations>/<id>.annotate.jsonl.
        #[arg(required = true)]
        image_ids: Vec<String>,
        /// The directory of hash-sites outputs.
        #[arg(long)]
        hashes: PathBuf,
        /// The directory of annotate outputs.
        #[arg(long)]
        annotations: PathBuf,
        /// The candidates TSV written: one row per consumer group or table holding a candidate.
        #[arg(long)]
        candidates: PathBuf,
        /// The cracks TSV written: one row per value a name from its code context hashes to.
        #[arg(long)]
        cracks: PathBuf,
    },
    /// Write one row per call each image's code makes to a Lua script function by name (module hash
    /// and name), through the by-name callers of data/lua_callers.tsv; see `mercs2_exemap::luacalls`.
    LuaCalls {
        /// The directory of functions exports (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// <image_id>=<file>: an image file (sha256 checked against images.tsv); repeat for every
        /// image of lua_callers.tsv.
        #[arg(long = "image", required = true)]
        images: Vec<String>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write one row per argument each Lua binding of an image reads (position, what it takes, reader),
    /// through the argument readers of data/lua_readers.tsv; see `mercs2_exemap::bindingargs`.
    BindingArgs {
        image_id: String,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The image's luareg export.
        #[arg(long)]
        luareg: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the name tables of an image (a name inline in a data record, function pointers after it),
    /// the input of `table` evidence; see `mercs2_exemap::tables`.
    Tables {
        image_id: String,
        /// The image file (sha256 checked against images.tsv).
        #[arg(long)]
        image: PathBuf,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The exports directory holding <image_id>.rtti.tsv (vtable slots are not record fields).
        #[arg(long)]
        exports: PathBuf,
        /// Written as <image_id>.tables.tsv by convention, beside the other exports.
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the function-pointer tables of a PC image (every data object holding function pointers, and the
    /// objects that hold their addresses), the input of `slot` evidence; see `mercs2_exemap::slots`.
    Slots {
        image_id: String,
        /// The image file (sha256 checked against the functions export).
        #[arg(long)]
        image: PathBuf,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The exports directory holding <image_id>.rtti.tsv (an RTTI vtable is marked, not matched by `slot`).
        #[arg(long)]
        exports: PathBuf,
        /// The longest an object runs when no named address follows it.
        #[arg(long, default_value_t = 65536)]
        object_cap: u32,
        /// Written as <image_id>.slots.tsv by convention, beside the other exports.
        #[arg(long)]
        out: PathBuf,
    },
    /// Write what every function of a PC image takes, reads, writes and calls, read from its bytes; see
    /// `mercs2_exemap::facts`.
    Facts {
        image_id: String,
        /// The image file (sha256 checked against the functions export).
        #[arg(long)]
        image: PathBuf,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The exports directory holding <image_id>.rtti.tsv.
        #[arg(long)]
        exports: PathBuf,
        /// The longest an object runs when no named address follows it.
        #[arg(long, default_value_t = 65536)]
        object_cap: u32,
        /// Write only this function; repeat for each. The whole image is read either way.
        #[arg(long)]
        only: Vec<String>,
        /// Written as <image_id>.facts.jsonl by convention, beside the other exports.
        #[arg(long)]
        out: PathBuf,
    },
    /// Write one row per place the game crates' Rust names an exe address (cites, code, unported,
    /// stand-in), classed against the image's functions; see `mercs2_exemap::portindex`.
    PortIndex {
        /// The workspace's crates directory; every crate in it must be listed in data/port_crates.tsv.
        #[arg(long)]
        crates: PathBuf,
        /// The image's functions export (<image_id>.functions.jsonl).
        #[arg(long)]
        functions: PathBuf,
        /// The image file itself (its sha256 must be the functions export's program_sha256).
        #[arg(long)]
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Walk the image from its entry point and the bindings the shipped scripts look up, and class every
    /// function reached, address-taken or unreferenced; see `mercs2_exemap::reach`. Joins the systems and
    /// the port index, and checks the walk against the functions the rig's original runs executed.
    Reach(Box<ReachArgs>),
    /// `reach`, and every trace a function is on: the roots each function can be reached from over the walk's edges,
    /// written to `--traces-dir` (see `mercs2_exemap::traces`). Takes every `reach` argument; `--traces-dir` is required.
    Traces(Box<ReachArgs>),
    /// Compare two `reach` runs through a `match` output: the reach class of every paired function, and the seeds
    /// of the two start lists paired by position (anchor function and distance).
    ReachCompare(Box<ReachCompareArgs>),
    /// Write the stand-in and unported sites the tip's port index adds to and removes from the
    /// base's; exit 1 when the tip adds a stand-in the accepted table does not hold.
    PortDiff {
        /// The port index of the commit the branch was cut from.
        #[arg(long)]
        base: PathBuf,
        /// The port index of the branch's tip.
        #[arg(long)]
        tip: PathBuf,
        /// The stand-ins the user accepted: va, file, why.
        #[arg(long)]
        accepted: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
}

/// The arguments of `exemap reach-compare`.
#[derive(clap::Args)]
struct ReachCompareArgs {
    /// `<a>.reach.tsv` and `<b>.reach.tsv`.
    #[arg(long)]
    a_reach: PathBuf,
    #[arg(long)]
    b_reach: PathBuf,
    /// `<a>.reach_seeds.tsv` and `<b>.reach_seeds.tsv`.
    #[arg(long)]
    a_seeds: PathBuf,
    #[arg(long)]
    b_seeds: PathBuf,
    /// The two image files, read for the leading bytes of paired seeds.
    #[arg(long)]
    a_image: PathBuf,
    #[arg(long)]
    b_image: PathBuf,
    /// The `match` output `<a>__<b>.tsv`.
    #[arg(long)]
    pairs: PathBuf,
    /// Written: the pairs whose classes differ, with both chains.
    #[arg(long)]
    out_classes: PathBuf,
    /// Written: every listed seed of `a` with its twin in `b`, then the listed seeds of `b` no `a` seed pairs to.
    #[arg(long)]
    out_seeds: PathBuf,
}

/// The arguments of `exemap reach`.
#[derive(clap::Args)]
struct ReachArgs {
    /// The image's functions export (<image_id>.functions.jsonl).
    #[arg(long)]
    functions: PathBuf,
    /// The image file (its sha256 must be the functions export's program_sha256); its entry point is a root.
    #[arg(long)]
    image: PathBuf,
    #[arg(long)]
    rtti: PathBuf,
    #[arg(long)]
    luareg: PathBuf,
    /// The script links of the shipped corpus against this image (lua/links/<corpus>--<image>.tsv).
    #[arg(long)]
    links: PathBuf,
    #[arg(long)]
    tables: PathBuf,
    #[arg(long)]
    port_index: PathBuf,
    /// engine_reassembled/CLASSIFICATION.csv
    #[arg(long)]
    classification: PathBuf,
    /// handoff/parity/overview/systems.json
    #[arg(long)]
    systems: PathBuf,
    /// A `match` output (`<other>__<this>.tsv`) the classification and the port index are carried through, when they
    /// are of another image: each of their rows moves to the address its function is paired with.
    #[arg(long)]
    carry_from: Option<PathBuf>,
    /// An extra root `label=0xVA`: where the program's code starts when the PE entry is not it (an image whose entry
    /// is still the protection stub). Repeatable.
    #[arg(long)]
    root: Vec<String>,
    /// The same for the rig's hits, when the runs were taken on another image: the executed set is translated and the
    /// holes check is cross-image.
    #[arg(long)]
    hits_from: Option<PathBuf>,
    /// The rig's runs directory; every original/hits.tsv under it is read.
    #[arg(long)]
    runs: PathBuf,
    #[arg(long)]
    out: PathBuf,
    /// The holes (functions a capture ran that the walk did not reach), one row each.
    #[arg(long)]
    holes: PathBuf,
    /// The functions no walk reached whose address is held in the bytes, one row each, with what holds them.
    #[arg(long)]
    residue: PathBuf,
    /// The nodes of the unreached graph that nothing points at (functions and data objects), one row each,
    /// with how many unreached functions lie below them.
    #[arg(long)]
    frontier: PathBuf,
    /// Start list for `CreateFunctions.java`: the reached `.text` addresses the export has no function at that
    /// the evidence supports, one hex VA per line (the format of `exemap seeds`).
    #[arg(long)]
    seeds: PathBuf,
    /// The evidence for each candidate of the start list, listed or not.
    #[arg(long)]
    seed_evidence: PathBuf,
    /// Starts a Ghidra `CreateFunctions.java` dry run refused: `va<TAB>reason` per line (the `created` table's rows with
    /// result `failed` give them). They are kept out of the start list and the evidence says why.
    #[arg(long)]
    seed_refused: Option<PathBuf>,
    /// Written: the `jmp [slot]` functions reached whose slot holds only SecuROM stubs (function, site, slot, code words seen).
    #[arg(long)]
    unread_slots: PathBuf,
    /// The functions nothing in the image references, one row each, with whether the walk reached them.
    #[arg(long)]
    control: PathBuf,
    /// An in-memory image of the same build captured from the running game (`image.bin` of a capture folder: the
    /// image from its base, raw layout). Read only for the words of `jmp [slot]` thunks, which the running game
    /// writes; its `.text` must equal the image's for 99% of the pages.
    #[arg(long)]
    runtime_image: Vec<PathBuf>,
    /// Diagnostic: do not follow a code address that is no function of the export (`*-code` edges), to measure
    /// what those edges add.
    #[arg(long)]
    no_code_pointers: bool,
    /// The longest a data object runs when no named address follows it, in bytes.
    #[arg(long, default_value_t = 65536)]
    object_cap: u32,
    /// The start list that was created as functions (one hex VA per line), to check against the start rule's
    /// refusals; needs `--created-kinds` and `--created-bad`.
    #[arg(long)]
    created: Option<PathBuf>,
    /// The `reach` seed evidence (`--seed-evidence` of the run that made the created list): the kind of each created start.
    #[arg(long)]
    created_kinds: Option<PathBuf>,
    /// Written: each created function the refusals fail, with the rule and the bytes that show it.
    #[arg(long)]
    created_bad: Option<PathBuf>,
    /// The functions export from before the list was created: a function of `--functions` that is in neither it nor
    /// `--created` was made by Ghidra's analysis; needs `--fragments`.
    #[arg(long)]
    before_functions: Option<PathBuf>,
    /// Written: each analysis-made function that is the continuation of another function whose export body ends before it.
    #[arg(long)]
    fragments: Option<PathBuf>,
    /// A start list (one hex VA per line) to treat as created: each address becomes a function of the export, so the
    /// walk can be rerun as it would be after Ghidra created them (the second run of a fixed point adds no start).
    #[arg(long)]
    assume_created: Option<PathBuf>,
    /// Where `traces` writes `<image_id>.edges.tsv`, `.roots.tsv` and `.traces.tsv` (required by `exemap traces`).
    #[arg(long)]
    traces_dir: Option<PathBuf>,
    /// How many roots the traces check against a plain walk from each alone (a fixed-seed sample).
    #[arg(long, default_value_t = 50)]
    sample: usize,
    /// The seed of that sample.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), ExitCode> {
    std::fs::write(path, bytes).map_err(|e| {
        eprintln!("error: cannot write {}: {e}", path.display());
        ExitCode::from(2)
    })
}

fn read(path: &Path) -> Result<Vec<u8>, ExitCode> {
    std::fs::read(path).map_err(|e| {
        eprintln!("error: cannot read {}: {e}", path.display());
        ExitCode::from(2)
    })
}

fn run(cli: Cli) -> Result<(), ExitCode> {
    let catalogue = Catalogue::embedded().map_err(|e| {
        eprintln!("error: the embedded catalogue is invalid: {e}");
        ExitCode::from(2)
    })?;
    let traces_mode = matches!(cli.command, Command::Traces(_));
    match cli.command {
        Command::Identify { exe } => {
            let bytes = read(&exe)?;
            let b = identify_in(&catalogue, &bytes).map_err(|e| {
                eprintln!("error: {}: {e}", exe.display());
                ExitCode::from(1)
            })?;
            println!("{}", b.id);
        }
        Command::Check { exe, reference } => {
            let bytes = read(&exe)?;
            let refb = read(&reference)?;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {}: {e}", exe.display());
                ExitCode::from(1)
            };
            let b = identify_in(&catalogue, &bytes).map_err(fail)?;
            let rows = membership::check(&catalogue, &bytes, &refb).map_err(fail)?;
            println!("build   {}", b.id);
            println!("layout  {}", b.layout);
            println!("overlays {}", rows.len());
            for o in rows {
                println!(
                    "  {:<14} {:<10} {:<4} 0x{:08x}..0x{:08x}  runs {:<7} bytes {:<9} {}",
                    o.kind.as_str(),
                    o.section,
                    o.space.as_str(),
                    o.start,
                    o.end,
                    o.runs,
                    o.diff_bytes,
                    o.detail.as_deref().unwrap_or(mercs2_exemap::NO_VALUE)
                );
            }
        }
        Command::Xex { xex, key, out } => {
            let bytes = read(&xex)?;
            let (pe, info) = unpack_xex(&bytes, key).map_err(|e| {
                eprintln!("error: {}: {e}", xex.display());
                ExitCode::from(1)
            })?;
            write(&out, &pe)?;
            println!("key        {}", key.as_str());
            println!("encrypted  {}", info.encrypted);
            println!("compression {}", info.compression);
            if info.compression == 2 {
                println!("lzx        window 0x{:x}, {} blocks, {} stream bytes", info.window_size, info.blocks, info.stream_len);
            }
            println!("image      {} bytes -> {}", pe.len(), out.display());
            println!("sha256     {}", mercs2_exemap::sha256_hex(&pe));
        }
        Command::GhidraPe { pe, out } => {
            let bytes = read(&pe)?;
            let fixed = ghidra_pe(&bytes).map_err(|e| {
                eprintln!("error: {}: {e}", pe.display());
                ExitCode::from(1)
            })?;
            write(&out, &fixed)?;
            println!("sha256     {}", mercs2_exemap::sha256_hex(&fixed));
        }
        Command::Starts { image, out } => {
            let bytes = read(&image)?;
            let (starts, source) = function_starts(&bytes).map_err(|e| {
                eprintln!("error: {}: {e}", image.display());
                ExitCode::from(1)
            })?;
            let text: String = starts.iter().map(|v| format!("{v:08x}\n")).collect();
            write(&out, text.as_bytes())?;
            match source {
                Source::Pdata { va, records } => println!(".pdata     0x{va:08x}, {records} records"),
                Source::Opd { va, descriptors, toc } => {
                    println!(".opd       0x{va:08x}, {descriptors} descriptors, entry TOC 0x{toc:08x}")
                }
            }
            println!("starts     {} -> {}", starts.len(), out.display());
        }
        Command::Derive { image_id, from, out } => {
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(|e| {
                eprintln!("error: the embedded images table is invalid: {e}");
                ExitCode::from(2)
            })?;
            let image = images.image(&image_id).ok_or_else(|| {
                eprintln!("error: images.tsv has no image {image_id}");
                ExitCode::from(1)
            })?;
            let mut file = std::fs::File::open(&from).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", from.display());
                ExitCode::from(2)
            })?;
            let bytes = mercs2_exemap::images::derive(image, &mut file).map_err(|e| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            })?;
            write(&out, &bytes)?;
            println!("image      {} ({} bytes) -> {}", image.id, bytes.len(), out.display());
            println!("sha256     {}", image.sha256);
        }
        Command::Imports { image_id, from, exports } => {
            use mercs2_exemap::images::Step;
            use mercs2_exemap::xbox::{import_records, imports_tsv, ImportKind, XboxExports};
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(|e| {
                eprintln!("error: the embedded images table is invalid: {e}");
                ExitCode::from(2)
            })?;
            let image = images.image(&image_id).ok_or_else(|| {
                eprintln!("error: images.tsv has no image {image_id}");
                ExitCode::from(1)
            })?;
            let mut file = std::fs::File::open(&from).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", from.display());
                ExitCode::from(2)
            })?;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let xex_steps = image.chain.iter().filter(|l| matches!(l.step, Step::Xex(_))).count();
            let unself_steps = image.chain.iter().filter(|l| matches!(l.step, Step::Unself(_))).count();
            if (xex_steps == 0) == (unself_steps == 0) {
                eprintln!(
                    "error: image {image_id}: its derivation chain has {xex_steps} xex steps and {unself_steps} unself steps; \
                     imports are read from the XEX or from the PS3 SELF's ELF of a chain with one of the two"
                );
                return Err(ExitCode::from(1));
            }
            if unself_steps > 0 {
                use mercs2_exemap::prx::{prx_imports, prx_imports_tsv, FnidNames, STUB_SIZE};
                let names = FnidNames::embedded().map_err(|e| {
                    eprintln!("error: the embedded FNID name tables are invalid: {e}");
                    ExitCode::from(2)
                })?;
                let elf = mercs2_exemap::images::derive_self_elf(image, &mut file).map_err(fail)?;
                let imports = prx_imports(&elf).map_err(|e| fail(mercs2_exemap::Error::new(format!("image {image_id}: {e}"))))?;
                let text = prx_imports_tsv(&imports, &names).map_err(|e| fail(mercs2_exemap::Error::new(format!("image {image_id}: {e}"))))?;
                let out = exports.join(format!("{image_id}.imports.tsv"));
                write(&out, text.as_bytes())?;
                let mut per_lib: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
                for i in &imports {
                    *per_lib.entry(i.library.as_str()).or_default() += 1;
                }
                for (lib, n) in &per_lib {
                    println!("library    {lib}: {n} functions");
                }
                let (lo, hi) = (imports[0].stub, imports[imports.len() - 1].stub + STUB_SIZE as u32);
                println!("stubs      0x{lo:08x}..0x{hi:08x}, {STUB_SIZE} bytes each");
                println!(
                    "imports    {} functions in {} libraries, 0 variables, every FNID named -> {}",
                    imports.len(),
                    per_lib.len(),
                    out.display()
                );
                return Ok(());
            }
            let xbox_exports = XboxExports::embedded().map_err(|e| {
                eprintln!("error: the embedded xbox_exports.tsv is invalid: {e}");
                ExitCode::from(2)
            })?;
            let (bytes, xex) = mercs2_exemap::images::derive_with_xex(image, &mut file).map_err(fail)?;
            let records = import_records(&xex, &bytes).map_err(|e| fail(mercs2_exemap::Error::new(format!("image {image_id}: {e}"))))?;
            let text = imports_tsv(&records, &xbox_exports).map_err(|e| fail(mercs2_exemap::Error::new(format!("image {image_id}: {e}"))))?;
            let out = exports.join(format!("{image_id}.imports.tsv"));
            write(&out, text.as_bytes())?;
            let mut per_lib: std::collections::BTreeMap<&str, (usize, usize)> = std::collections::BTreeMap::new();
            for r in &records {
                let e = per_lib.entry(r.library.as_str()).or_default();
                match r.kind {
                    ImportKind::Function => e.0 += 1,
                    ImportKind::Variable => e.1 += 1,
                }
            }
            for (lib, (f, v)) in &per_lib {
                println!("library    {lib}: {} records ({f} function, {v} variable)", f + v);
            }
            println!("imports    {} records, every one named -> {}", records.len(), out.display());
        }
        Command::Rtti { image, out } => {
            let bytes = read(&image)?;
            let vts = mercs2_exemap::rtti::vtables(&bytes).map_err(|e| {
                eprintln!("error: {}: {e}", image.display());
                ExitCode::from(1)
            })?;
            let mut text = String::from("abi\traw_name\tclass\tvtable\tsubobject_offset\tslot\tfunction\tdeleting_destructor\n");
            let mut slots = 0usize;
            for v in &vts {
                for (i, f) in v.slots.iter().enumerate() {
                    text.push_str(&format!(
                        "{}\t{}\t{}\t0x{:08x}\t{}\t{}\t0x{:08x}\t{}\n",
                        v.abi.as_str(),
                        v.raw_name,
                        v.class.as_deref().unwrap_or(""),
                        v.va,
                        v.subobject_offset,
                        i,
                        f,
                        v.deleting_destructor.map(|k| k.to_string()).unwrap_or_default()
                    ));
                    slots += 1;
                }
            }
            write(&out, text.as_bytes())?;
            let classes: std::collections::BTreeSet<&str> = vts.iter().map(|v| v.raw_name.as_str()).collect();
            println!("vtables    {} ({} classes, {} slots) -> {}", vts.len(), classes.len(), slots, out.display());
        }
        Command::Luareg { image, out } => {
            let bytes = read(&image)?;
            let tables = mercs2_exemap::luareg::tables(&bytes).map_err(|e| {
                eprintln!("error: {}: {e}", image.display());
                ExitCode::from(1)
            })?;
            let mut text = String::from("table\tnamespace\tindex\tname\tfunction\n");
            let mut entries = 0usize;
            for t in &tables {
                for (i, (name, f)) in t.entries.iter().enumerate() {
                    text.push_str(&format!(
                        "0x{:08x}\t{}\t{}\t{}\t0x{:08x}\n",
                        t.va,
                        t.namespace.as_deref().unwrap_or(""),
                        i,
                        name,
                        f
                    ));
                    entries += 1;
                }
            }
            write(&out, text.as_bytes())?;
            let named = tables.iter().filter(|t| t.namespace.is_some()).count();
            println!("tables     {} ({} named by a registry, {} entries) -> {}", tables.len(), named, entries, out.display());
        }
        Command::CorpusDerive { corpus_id, wad, from, work } => {
            use mercs2_exemap::corpus::{derive, Corpora, Env};
            let corpora = Corpora::embedded().map_err(|e| {
                eprintln!("error: the embedded corpus tables are invalid: {e}");
                ExitCode::from(2)
            })?;
            let w = corpora.wads_of(&corpus_id).find(|w| w.name == wad).ok_or_else(|| {
                eprintln!("error: wads.tsv has no {wad} in corpus {corpus_id}");
                ExitCode::from(1)
            })?;
            let path = derive(w, &from, &Env { work }).map_err(|e| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            })?;
            println!("wad        {corpus_id} {wad} -> {}", path.display());
            println!("sha256     {}", w.sha256);
        }
        Command::LuaScripts { wad, dump } => {
            let ws = mercs2_exemap::wadscripts::scripts(&wad).map_err(|e| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            })?;
            if let Some(dir) = &dump {
                std::fs::create_dir_all(dir).map_err(|e| {
                    eprintln!("error: create {}: {e}", dir.display());
                    ExitCode::from(2)
                })?;
                for s in &ws.scripts {
                    for c in &s.chunks {
                        let name = format!("{}_{}_{:08x}.{}", s.block, s.entry, s.name_hash, String::from_utf8_lossy(&c.tag));
                        write(&dir.join(name), &c.body)?;
                    }
                }
            }
            use mercs2_exemap::luachunk::{decode, decode_info, encode, Proto};
            fn walk(p: &Proto, f: &mut impl FnMut(&Proto)) {
                f(p);
                for q in &p.protos {
                    walk(q, f);
                }
            }
            println!("block\tentry\tname_hash\tname\tfunctions\tinstructions\tdebug\tblock_path\tchunks");
            let (mut functions_total, mut instructions_total) = (0usize, 0usize);
            for s in &ws.scripts {
                let what = format!("block {} entry {} (0x{:08x})", s.block, s.entry, s.name_hash);
                let fail = |m: String| {
                    eprintln!("error: {what}: {m}");
                    ExitCode::from(1)
                };
                let info = s.chunk(b"INFO").ok_or_else(|| fail("no INFO descriptor".into()))?;
                let info = decode_info(info, ws.endian).map_err(|e| fail(e.to_string()))?;
                let binn = s.chunk(b"BINN").ok_or_else(|| fail("no BINN descriptor".into()))?;
                let chunk = decode(binn).map_err(|e| fail(e.to_string()))?;
                if chunk.endian != ws.endian {
                    return Err(fail(format!("a {:?} chunk in a {:?} WAD", chunk.endian, ws.endian)));
                }
                if encode(&chunk) != binn {
                    return Err(fail("the decoded chunk does not re-encode to its bytes".into()));
                }
                let (mut functions, mut instructions, mut debug) = (0usize, 0usize, false);
                walk(&chunk.main, &mut |p| {
                    functions += 1;
                    instructions += p.code.len();
                    debug |= p.source.is_some() || !p.line_info.is_empty() || !p.loc_vars.is_empty() || !p.upvalues.is_empty();
                });
                functions_total += functions;
                instructions_total += instructions;
                let chunks: Vec<String> =
                    s.chunks.iter().map(|c| format!("{}:{}", String::from_utf8_lossy(&c.tag), c.body.len())).collect();
                println!(
                    "{}\t{}\t0x{:08x}\t{}\t{functions}\t{instructions}\t{}\t{}\t{}",
                    s.block,
                    s.entry,
                    s.name_hash,
                    info.name,
                    if debug { "yes" } else { "stripped" },
                    s.block_path,
                    chunks.join(",")
                );
            }
            eprintln!(
                "scripts    {} ({:?}), {functions_total} functions, {instructions_total} instructions, every chunk decoded and re-encoded byte for byte",
                ws.scripts.len(),
                ws.endian
            );
        }
        Command::LuaIndex { corpus_id, wads, out } => {
            use mercs2_exemap::corpus::Corpora;
            use mercs2_exemap::luaindex::{index, HEADER};
            let corpora = Corpora::embedded().map_err(|e| {
                eprintln!("error: the embedded corpus tables are invalid: {e}");
                ExitCode::from(2)
            })?;
            let rows = index(&corpora, &corpus_id, &wads).map_err(|e| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            })?;
            let mut text = String::from(HEADER);
            text.push('\n');
            for r in &rows {
                text.push_str(&r.tsv());
                text.push('\n');
            }
            write(&out, text.as_bytes())?;
            let scripts: std::collections::BTreeSet<(&str, u32)> = rows.iter().map(|r| (r.wad.as_str(), r.name_hash)).collect();
            println!("functions  {} in {} scripts -> {}", rows.len(), scripts.len(), out.display());
        }
        Command::LuaPair { a, b, out } => {
            use mercs2_exemap::luapair::{pair, parse_index, Pairing};
            let load = |p: &Path| {
                let text = std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: read {}: {e}", p.display());
                    ExitCode::from(2)
                })?;
                parse_index(&text).map_err(|e| {
                    eprintln!("error: {}: {e}", p.display());
                    ExitCode::from(1)
                })
            };
            let (ra, rb) = (load(&a)?, load(&b)?);
            let pairs = pair(&ra, &rb).map_err(|e| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            })?;
            let mut text = String::from("kind\tscript\tpath_a\tpath_b\n");
            let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
            for p in &pairs {
                let (kind, script, pa, pb) = match p {
                    Pairing::Pair { script, a, b, class } => (class.name(), script.as_str(), a.as_str(), b.as_str()),
                    Pairing::OnlyA { script, path } => ("only-a", script.as_str(), path.as_str(), ""),
                    Pairing::OnlyB { script, path } => ("only-b", script.as_str(), "", path.as_str()),
                    Pairing::ScriptOnlyA { script } => ("script-only-a", script.as_str(), "", ""),
                    Pairing::ScriptOnlyB { script } => ("script-only-b", script.as_str(), "", ""),
                };
                *counts.entry(kind).or_default() += 1;
                text.push_str(&format!("{kind}\t{script}\t{pa}\t{pb}\n"));
            }
            write(&out, text.as_bytes())?;
            let summary: Vec<String> = counts.iter().map(|(k, n)| format!("{k}={n}")).collect();
            println!("pairs      {} -> {}", summary.join(" "), out.display());
        }
        Command::LuaLink { index, luareg, out } => {
            use mercs2_exemap::lualink::{link, parse_luareg, Link};
            let read = |p: &Path| {
                std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: read {}: {e}", p.display());
                    ExitCode::from(2)
                })
            };
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let rows = mercs2_exemap::luapair::parse_index(&read(&index)?).map_err(fail)?;
            let reg = parse_luareg(&read(&luareg)?).map_err(fail)?;
            let links = link(&rows, &reg).map_err(fail)?;
            let mut text = String::from("script\tpath\tlookup\tstatus\tfunction\n");
            let mut distinct: std::collections::BTreeMap<&str, (&str, String)> = std::collections::BTreeMap::new();
            for l in &links {
                let (status, f) = match &l.link {
                    Link::Resolved(a) => ("resolved", format!("0x{a:08x}")),
                    Link::Ambiguous(v) => ("ambiguous", v.iter().map(|a| format!("0x{a:08x}")).collect::<Vec<_>>().join(";")),
                    Link::UnregisteredInNativeNamespace => ("unregistered-in-native-namespace", String::new()),
                    Link::LuaNamespace => ("lua-namespace", String::new()),
                };
                text.push_str(&format!("{}\t{}\t{}\t{status}\t{f}\n", l.script, l.path, l.lookup));
                distinct.insert(l.lookup.as_str(), (status, f));
            }
            write(&out, text.as_bytes())?;
            let count = |s: &str| distinct.values().filter(|(st, _)| *st == s).count();
            let namespaces: std::collections::BTreeSet<&str> =
                reg.keys().map(|(ns, _)| ns.as_str()).filter(|ns| !ns.is_empty()).collect();
            println!("namespaces {} named by the luareg export", namespaces.len());
            println!(
                "lookups    {} sites, {} distinct: {} resolved, {} ambiguous, {} unregistered in a native namespace, {} in a Lua namespace -> {}",
                links.len(),
                distinct.len(),
                count("resolved"),
                count("ambiguous"),
                count("unregistered-in-native-namespace"),
                count("lua-namespace"),
                out.display()
            );
        }
        Command::Match { image_a, image_b, exports, evidence, out, conflicts } => {
            use mercs2_exemap::matcher::{match_images, Evidence, Exports};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let lookup = |id: &str| {
                images.image(id).ok_or_else(|| {
                    eprintln!("error: images.tsv has no image {id}");
                    ExitCode::from(1)
                })
            };
            let (ia, ib) = (lookup(&image_a)?, lookup(&image_b)?);
            let mut ev = std::collections::BTreeSet::new();
            for e in evidence.split(',') {
                ev.insert(Evidence::parse(e).ok_or_else(|| {
                    eprintln!("error: unknown evidence {e:?}; expected vtable, lua, table, slot, bytes, string or callee");
                    ExitCode::from(1)
                })?);
            }
            let sigs = ev.iter().any(|e| matches!(e, Evidence::Bytes | Evidence::String | Evidence::Callee));
            let mut a = Exports::load(&exports, &image_a, sigs).map_err(fail)?;
            let mut b = Exports::load(&exports, &image_b, sigs).map_err(fail)?;
            if ev.contains(&Evidence::Table) {
                a.load_tables(&exports, &image_a).map_err(fail)?;
                b.load_tables(&exports, &image_b).map_err(fail)?;
            }
            if ev.contains(&Evidence::Slot) {
                a.load_slots(&exports, &image_a).map_err(fail)?;
                b.load_slots(&exports, &image_b).map_err(fail)?;
            }
            let anchors = mercs2_exemap::matcher::anchors(&images).map_err(fail)?;
            let anchored = mercs2_exemap::matcher::anchor_pairs(&image_a, &image_b, &anchors);
            let o = match_images(&a, &b, ia.ghidra_language == ib.ghidra_language, &ev, &anchored).map_err(fail)?;
            let mut text = format!("{image_a}\t{image_b}\tevidence\n");
            let mut by_kind = std::collections::BTreeMap::new();
            for p in &o.pairs {
                let es: Vec<&str> = p.evidence.iter().map(|e| e.as_str()).collect();
                for e in &es {
                    *by_kind.entry(*e).or_insert(0usize) += 1;
                }
                text.push_str(&format!("0x{:08x}\t0x{:08x}\t{}\n", p.a, p.b, es.join(",")));
            }
            write(&out, text.as_bytes())?;
            let mut ctext = String::from("side\tfunction\tcandidates\n");
            for c in &o.conflicts {
                let cands: Vec<String> = c
                    .candidates
                    .iter()
                    .map(|(f, es)| format!("0x{f:08x}({})", es.iter().map(|e| e.as_str()).collect::<Vec<_>>().join("+")))
                    .collect();
                ctext.push_str(&format!("{}\t0x{:08x}\t{}\n", c.side, c.function, cands.join(" ")));
            }
            // A sole candidate that is not corroborated: side `uncorroborated`, the image_a function,
            // and its one image_b candidate.
            for p in &o.uncorroborated {
                let es: Vec<&str> = p.evidence.iter().map(|e| e.as_str()).collect();
                ctext.push_str(&format!("uncorroborated\t0x{:08x}\t0x{:08x}({})\n", p.a, p.b, es.join("+")));
            }
            // A rejected candidate: side is the reason, the image_a function, then its image_b
            // function with the rejected evidence and both functions' mhash.
            let mut by_reason = std::collections::BTreeMap::new();
            for r in &o.rejected {
                *by_reason.entry(r.reason.as_str()).or_insert(0usize) += 1;
                let es: Vec<&str> = r.evidence.iter().map(|e| e.as_str()).collect();
                ctext.push_str(&format!(
                    "{}\t0x{:08x}\t0x{:08x}({}) mhash_a={} mhash_b={}\n",
                    r.reason.as_str(),
                    r.a,
                    r.b,
                    es.join("+"),
                    r.mhash_a,
                    r.mhash_b
                ));
            }
            // `slot` evidence: a rejected table pair, an ambiguous table, a slot clash or a candidate dropped for
            // its signature: side is the reason, then the image_a table (or function), the image_b one, and the
            // detail.
            if let Some(s) = &o.slot {
                for (reason, x, y, detail) in &s.rows {
                    ctext.push_str(&format!("{reason}\t0x{x:08x}\t0x{y:08x}({detail})\n"));
                }
            }
            write(&conflicts, ctext.as_bytes())?;
            if let Some(s) = &o.slot {
                println!("slot       {} rounds; first round {:?}", s.rounds, s.first.clone().unwrap_or_default());
                println!("slot       last round {:?}", s.last);
            }
            println!("pairs      {} -> {}", o.pairs.len(), out.display());
            println!("evidence   {:?}", by_kind);
            println!(
                "conflicts  {} (+ {} uncorroborated sole candidates) -> {}",
                o.conflicts.len(),
                o.uncorroborated.len(),
                conflicts.display()
            );
            println!("rejected   {} {:?} -> {}", o.rejected.len(), by_reason, conflicts.display());
            let chk =mercs2_exemap::matcher::check_anchors(&image_a, &image_b, &o, &anchors);
            println!("anchors    {} agree, {} unmatched, {} contradicted", chk.agreeing, chk.unmatched, chk.contradicted.len());
            if !chk.contradicted.is_empty() {
                for (an, p) in &chk.contradicted {
                    eprintln!(
                        "error: anchor {} 0x{:08x} <-> {} 0x{:08x} ({}) is contradicted by the accepted pair 0x{:08x} <-> 0x{:08x}",
                        an.image_a, an.va_a, an.image_b, an.va_b, an.verified_by, p.a, p.b
                    );
                }
                return Err(ExitCode::from(1));
            }
        }
        Command::Translate { image, address, to, matches } => {
            use mercs2_exemap::xmap::{load_dir, parse_address, path_str, Graph, Verdict, Walk};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            for id in [&image, &to] {
                if images.image(id).is_none() {
                    eprintln!("error: images.tsv has no image {id}");
                    return Err(ExitCode::from(1));
                }
            }
            if image == to {
                eprintln!("error: {image} is both the source and the target image");
                return Err(ExitCode::from(1));
            }
            let f = parse_address(&address).map_err(fail)?;
            let dir = load_dir(&matches, &images).map_err(fail)?;
            let g = Graph::new(&dir.pairs).map_err(fail)?;
            let t = g.translate(&image, f, &to);
            for (p, w) in &t.paths {
                match w {
                    Walk::Answer(r) => println!("path       {:<70} 0x{r:08x}", path_str(p)),
                    Walk::Stops { at, function } => println!(
                        "path       {:<70} stops: {} 0x{function:08x} has no pair with {}",
                        path_str(p),
                        p[*at],
                        p[*at + 1]
                    ),
                }
            }
            match t.verdict() {
                Verdict::Agreed(r) => {
                    let answering = t.paths.iter().filter(|(_, w)| matches!(w, Walk::Answer(_))).count();
                    println!("{to} 0x{r:08x} ({answering} of {} paths answer, all agree)", t.paths.len());
                }
                Verdict::NoPath => {
                    eprintln!("error: {image} 0x{f:08x} is untranslatable: the match graph has no path from {image} to {to}");
                    return Err(ExitCode::from(1));
                }
                Verdict::Untranslated => {
                    eprintln!("error: {image} 0x{f:08x} is untranslatable: every one of the {} paths to {to} stops", t.paths.len());
                    return Err(ExitCode::from(1));
                }
                Verdict::Contradicted(answers) => {
                    eprintln!("error: {image} 0x{f:08x} -> {to}: the paths disagree");
                    for (r, idx) in &answers {
                        let ps: Vec<String> = idx.iter().map(|i| path_str(&t.paths[*i].0)).collect();
                        eprintln!("  0x{r:08x} via {}", ps.join(", "));
                    }
                    return Err(ExitCode::from(1));
                }
            }
        }
        Command::Lineages { functions, matches, refused, proposed, reviewed, pc_image, out } => {
            use mercs2_exemap::accept::{parse_joined, parse_reviewed, proposed_matches, refused_joined, Verdict};
            use mercs2_exemap::lineages::{contradictions_text, join_refusing, lineages_text, parse_refusals, read_builds};
            use mercs2_exemap::xmap::load_dir;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let builds = read_builds(&functions, &images).map_err(fail)?;
            let mut dir = load_dir(&matches, &images).map_err(fail)?;
            let match_files = dir.pairs.len();
            let mut proposed_count = 0;
            for path in &proposed {
                let text = std::fs::read_to_string(path).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", path.display());
                    ExitCode::from(2)
                })?;
                let pairs = parse_joined(&text, &path.display().to_string()).map_err(fail)?;
                for p in &pairs {
                    for id in [&p.image_a, &p.image_b] {
                        if images.image(id).is_none() {
                            eprintln!("error: {}: image {id} is not in images.tsv", path.display());
                            return Err(ExitCode::from(1));
                        }
                    }
                }
                proposed_count += pairs.len();
                dir.pairs.extend(proposed_matches(&pairs));
            }
            let refused_set = match &refused {
                Some(path) => {
                    let text = std::fs::read_to_string(path).map_err(|e| {
                        eprintln!("error: cannot read {}: {e}", path.display());
                        ExitCode::from(2)
                    })?;
                    parse_refusals(&text, &path.display().to_string()).map_err(fail)?
                }
                None => Default::default(),
            };
            let l = join_refusing(&builds, &dir, &refused_set).map_err(fail)?;
            if let Some(path) = &reviewed {
                let Some(pc) = pc_image.as_deref() else {
                    eprintln!("error: --reviewed needs --pc-image");
                    return Err(ExitCode::from(2));
                };
                let text = std::fs::read_to_string(path).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", path.display());
                    ExitCode::from(2)
                })?;
                let reviewed_rows = parse_reviewed(&text, &path.display().to_string()).map_err(fail)?;
                let joined = refused_joined(&l.rows, pc, &reviewed_rows).map_err(fail)?;
                if !joined.is_empty() {
                    for j in &joined {
                        eprintln!("error: {j}");
                    }
                    eprintln!("error: {} reviewed refused or open pairs share a lineage; nothing was written", joined.len());
                    return Err(ExitCode::from(1));
                }
                let checked = reviewed_rows.values().filter(|r| r.verdict != Verdict::Same).count();
                println!("reviewed   {checked} refused or open pairs checked: none shares a lineage");
            }
            let contradictions = out.with_extension("contradictions.tsv");
            write(&out, lineages_text(&l).as_bytes())?;
            write(&contradictions, contradictions_text(&l).as_bytes())?;
            println!("builds     {} functions exports, {match_files} pairs files", builds.len());
            println!("proposed   {proposed_count} pairs joined as proposed (their joined_by says proposed)");
            println!("refused    {} pairs left out (the reviewed list)", l.refused_pairs);
            println!("lineages   {} rows, {} lineages by platforms:", l.rows.len(), l.by_platforms.len());
            for (platforms, n) in &l.by_platforms {
                println!("  {platforms:<16} {n}");
            }
            for b in &l.per_build {
                println!("build      {:<22} {:>6} functions, {:>6} in a lineage with another platform", b.image_id, b.functions, b.with_other_platform);
            }
            println!("contradictions {} lineages -> {}", l.contradictions.len(), contradictions.display());
            println!("lineages   -> {}", out.display());
        }
        Command::Propose {
            pc_functions,
            pc_hashes,
            x_functions,
            x_hashes,
            known,
            refused,
            holdouts,
            source,
            no_shape,
            out_dir,
        } => {
            use mercs2_exemap::lineages::{parse_refusals, PairKey};
            use mercs2_exemap::propose::offsets::Source;
            use mercs2_exemap::propose::{run, shape, summary_text, Build, SEED};
            use mercs2_exemap::xmap::parse_pairs;
            let source = match source.as_str() {
                "typed" => Source::Typed,
                "rough" => Source::Rough,
                other => {
                    eprintln!("error: --source is {other:?}; it must be typed or rough");
                    return Err(ExitCode::from(2));
                }
            };
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let known_text = std::fs::read_to_string(&known).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", known.display());
                ExitCode::from(2)
            })?;
            let pairs = parse_pairs(&known_text, &known.display().to_string()).map_err(fail)?;
            let refused_set: std::collections::BTreeSet<PairKey> = match &refused {
                Some(path) => {
                    let text = std::fs::read_to_string(path).map_err(|e| {
                        eprintln!("error: cannot read {}: {e}", path.display());
                        ExitCode::from(2)
                    })?;
                    parse_refusals(&text, &path.display().to_string()).map_err(fail)?
                }
                None => Default::default(),
            };
            let mut pc_list = read_build_list(&pc_functions, &pc_hashes, &pairs.image_a, &images)?;
            let mut x_list = read_build_list(&x_functions, &x_hashes, &pairs.image_b, &images)?;
            shape::attach(source, &mut [&mut pc_list, &mut x_list]);
            let pc = Build::new(&pairs.image_a, pc_list);
            let x = Build::new(&pairs.image_b, x_list);
            std::fs::create_dir_all(&out_dir).map_err(|e| {
                eprintln!("error: cannot create {}: {e}", out_dir.display());
                ExitCode::from(2)
            })?;
            let report = run(&pc, &x, &pairs, &refused_set, &out_dir, holdouts, no_shape).map_err(fail)?;
            print!("{}", summary_text(&report));
            println!("seed       {SEED}; tables -> {}", out_dir.display());
        }
        Command::ProposeCross { runs, lineages, out, strict: strict_out } => {
            use mercs2_exemap::propose::cross::{cross, read_accepted, read_lineages};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let mut loaded = Vec::new();
            for dir in &runs {
                let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                let Some((_, x_build)) = name.split_once("__") else {
                    eprintln!("error: run folder {name} is not named <pc>__<x>");
                    return Err(ExitCode::from(1));
                };
                let accepted = read_accepted(dir, x_build).map_err(fail)?;
                // The label names the job round too (`proposals3/pc-v10__x360-retail`).
                let job = dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or_default();
                loaded.push((format!("{job}/{name}"), accepted));
            }
            let lin = read_lineages(&lineages).map_err(fail)?;
            let report = cross(&loaded, &lin).map_err(fail)?;
            write(&out, report.text.as_bytes())?;
            for ((a, b), (agree, disagree, unjudged)) in &report.counts {
                println!("cross      {a} / {b}: agree {agree}, disagree {disagree}, unjudged {unjudged}");
            }
            let strict = mercs2_exemap::propose::cross::strict(&loaded, &lin).map_err(fail)?;
            write(&strict_out, mercs2_exemap::propose::cross::strict_text(&strict).as_bytes())?;
            println!(
                "strict     {} PC functions strict of {} covered by all three Xbox builds (contradicted {}, two partners in one build {}, only calls {})",
                strict.strict, strict.covered, strict.contradicted, strict.two_in_one_build, strict.only_calls
            );
            println!("accepted   {} pairs over {} runs -> {}", loaded.iter().map(|(_, a)| a.len()).sum::<usize>(), loaded.len(), out.display());
        }
        Command::ProposeAccept { strict, functions, hashes, reviewed, source, known, refused, out_dir } => {
            use mercs2_exemap::accept::{accept, held_text, joined_text, known_pairs, load_pair, parse_reviewed, parse_strict, pc_image, summary_text, x_builds};
            use mercs2_exemap::lineages::{parse_refusals, PairKey};
            use mercs2_exemap::propose::offsets::Source;
            use mercs2_exemap::xmap::load_dir;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let source = match source.as_str() {
                "typed" => Source::Typed,
                "rough" => Source::Rough,
                other => {
                    eprintln!("error: --source is {other:?}; it must be typed or rough");
                    return Err(ExitCode::from(2));
                }
            };
            let read = |path: &PathBuf| {
                std::fs::read_to_string(path).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", path.display());
                    ExitCode::from(2)
                })
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let rows = parse_strict(&read(&strict)?, &strict.display().to_string()).map_err(fail)?;
            let pc = pc_image(&rows).map_err(fail)?;
            let reviewed_rows = parse_reviewed(&read(&reviewed)?, &reviewed.display().to_string()).map_err(fail)?;
            let refused_set: std::collections::BTreeSet<PairKey> = match &refused {
                Some(path) => parse_refusals(&read(path)?, &path.display().to_string()).map_err(fail)?,
                None => Default::default(),
            };
            let known_list = match &known {
                Some(dir) => {
                    if refused.is_none() {
                        eprintln!("error: --known needs --refused: the measure leaves out the pairs the join leaves out");
                        return Err(ExitCode::from(2));
                    }
                    let matches = load_dir(dir, &images).map_err(fail)?;
                    let (pairs, left_out) = known_pairs(&matches, &pc, &x_builds(&rows), &refused_set);
                    println!("known      {} pairs measured, {left_out} left out (the reviewed refused list)", pairs.len());
                    pairs
                }
                None => Vec::new(),
            };
            let acc = accept(rows, &pc, &reviewed_rows, &known_list, |x_build| {
                load_pair(&functions, &hashes, &pc, x_build, source, &images)
            })
            .map_err(fail)?;
            std::fs::create_dir_all(&out_dir).map_err(|e| {
                eprintln!("error: cannot create {}: {e}", out_dir.display());
                ExitCode::from(2)
            })?;
            let joined_path = out_dir.join("joined.tsv");
            let held_path = out_dir.join("held.tsv");
            write(&joined_path, joined_text(&acc).as_bytes())?;
            write(&held_path, held_text(&acc).as_bytes())?;
            print!("{}", summary_text(&acc));
            println!("joined     -> {}", joined_path.display());
            println!("held       -> {}", held_path.display());
        }
        Command::ProposeCrossCheck { ps3_functions, ps3_hashes, ps3_build, xbox_functions, xbox_hashes, xbox_build, runs, source, out } => {
            use mercs2_exemap::propose::cross::read_accepted;
            use mercs2_exemap::propose::crosscheck::{check, Pair};
            use mercs2_exemap::propose::Build;
            use mercs2_exemap::propose::offsets::Source as OffsetSource;
            use mercs2_exemap::propose::shape::weigh;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let source = match source.as_str() {
                "typed" => OffsetSource::Typed,
                "rough" => OffsetSource::Rough,
                other => {
                    eprintln!("error: --source is {other:?}; it must be typed or rough");
                    return Err(ExitCode::from(2));
                }
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let mut ps3_list = read_build_list(&ps3_functions, &ps3_hashes, &ps3_build, &images)?;
            let mut xbox_list = read_build_list(&xbox_functions, &xbox_hashes, &xbox_build, &images)?;
            let shapes = {
                let lists = vec![ps3_list.iter().map(|f| &f.counts).collect(), xbox_list.iter().map(|f| &f.counts).collect()];
                weigh(source, &lists)
            };
            let [ps3_shapes, xbox_shapes]: [Vec<_>; 2] = shapes.try_into().map_err(|_| {
                eprintln!("error: the joint weights are not two builds");
                ExitCode::from(1)
            })?;
            let ps3 = Build::new(&ps3_build, std::mem::take(&mut ps3_list));
            let xbox = Build::new(&xbox_build, std::mem::take(&mut xbox_list));
            // The partner of each PC function in each of the two builds: the last run of the build wins.
            let mut to_ps3 = std::collections::BTreeMap::new();
            let mut to_xbox = std::collections::BTreeMap::new();
            for dir in &runs {
                let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                let Some((_, x_build)) = name.split_once("__") else {
                    eprintln!("error: run folder {name} is not named <pc>__<x>");
                    return Err(ExitCode::from(1));
                };
                let accepted = read_accepted(dir, x_build).map_err(fail)?;
                for a in &accepted {
                    if x_build == ps3_build {
                        to_ps3.insert(a.pc, a.x);
                    } else if x_build == xbox_build {
                        to_xbox.insert(a.pc, a.x);
                    }
                }
            }
            let mut pairs = Vec::new();
            let mut derived = std::collections::HashMap::new();
            for (&pc, &s) in &to_ps3 {
                if let Some(&x) = to_xbox.get(&pc) {
                    pairs.push(Pair { pc, ps3: s, xbox: x });
                    derived.insert(s, x);
                }
            }
            let (tally, text) = check(&ps3, &xbox, &pairs, &derived, &ps3_shapes, &xbox_shapes).map_err(fail)?;
            write(&out, text.as_bytes())?;
            println!(
                "ps3-xbox   {} PC functions have a {ps3_build} and a {xbox_build} partner: supported {}, contradicted {}, silent {} -> {}",
                tally.pairs,
                tally.supported,
                tally.contradicted,
                tally.silent,
                out.display()
            );
        }
        Command::Coverage { matches, out, contradictions } => {
            use mercs2_exemap::xmap::{load_dir, Graph, CONTRADICTIONS_HEADER, COVERAGE_HEADER};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let dir = load_dir(&matches, &images).map_err(fail)?;
            let g = Graph::new(&dir.pairs).map_err(fail)?;
            let (rows, cs) = g.coverage();
            let mut text = format!("{COVERAGE_HEADER}\n");
            for r in &rows {
                text.push_str(&r.tsv());
                text.push('\n');
            }
            write(&out, text.as_bytes())?;
            let mut ctext = format!("{CONTRADICTIONS_HEADER}\n");
            for c in &cs {
                ctext.push_str(&c.tsv());
                ctext.push('\n');
            }
            write(&contradictions, ctext.as_bytes())?;
            println!(
                "graph      {} images, {} pairs files ({} conflicts files not read: they name no images)",
                g.images().count(),
                dir.pairs.len(),
                dir.conflicts_files
            );
            for r in &rows {
                println!(
                    "{:<22} -> {:<22} {:>6} functions: {:>6} translated ({:>6} direct, {:>6} confirmed by a composed path, {:>6} composed only), {:>4} contradicted ({:>4} against a direct pair), {:>6} untranslated",
                    r.image, r.to, r.functions, r.translated, r.direct, r.direct_confirmed, r.composed_only, r.contradicted, r.contradicted_direct, r.untranslated
                );
            }
            println!("coverage   -> {}", out.display());
            println!("contradictions {} -> {}", cs.len(), contradictions.display());
            if !cs.is_empty() {
                eprintln!("error: {} translations are contradicted by the match graph", cs.len());
                return Err(ExitCode::from(1));
            }
        }
        Command::Annotate { image_id, functions, exports, matches, out } => {
            use mercs2_exemap::annotate::{annotate, annotated_image, read_functions, sidecar_names};
            use mercs2_exemap::xmap::{load_dir, Graph};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let image = annotated_image(&images, &image_id).map_err(fail)?;
            let text = std::fs::read_to_string(&functions).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", functions.display());
                ExitCode::from(2)
            })?;
            let file = read_functions(&text, &functions.display().to_string()).map_err(fail)?;
            drop(text);
            let names = sidecar_names(&exports, image).map_err(fail)?;
            let dir = load_dir(&matches, &images).map_err(fail)?;
            let g = Graph::new(&dir.pairs).map_err(fail)?;
            let a = annotate(&images, &image_id, &file, &names, &g).map_err(fail)?;
            write(&out, a.text.as_bytes())?;
            println!(
                "graph      {} images, {} pairs files ({} conflicts files not read: they name no images)",
                g.images().count(),
                dir.pairs.len(),
                dir.conflicts_files
            );
            for (source, (on, off)) in &a.sidecar_rows {
                println!("names      {source:<7} {on} rows name a function, {off} rows name an address that is no function of the functions file");
            }
            for (to, n) in &a.translated {
                println!("{image_id:<22} -> {to:<22} {n:>6} of {} functions translated", a.functions);
            }
            println!("untranslatable {} (no path in the graph)", a.untranslatable_images.join(" "));
            println!("functions  {} -> {}", a.functions, out.display());
        }
        Command::Seeds { image_id, functions, exports, out, names } => {
            use mercs2_exemap::annotate::{annotated_image, read_functions, seeds, sidecar_names};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let image = annotated_image(&images, &image_id).map_err(fail)?;
            let text = std::fs::read_to_string(&functions).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", functions.display());
                ExitCode::from(2)
            })?;
            let file = read_functions(&text, &functions.display().to_string()).map_err(fail)?;
            drop(text);
            let by_va = sidecar_names(&exports, image).map_err(fail)?;
            let s = seeds(&images, &image_id, &file, &by_va).map_err(fail)?;
            write(&out, s.starts.as_bytes())?;
            write(&names, s.names.as_bytes())?;
            println!("seeds      {} rtti/luareg targets that are no function of {} -> {}", s.count, functions.display(), out.display());
            println!("names      -> {}", names.display());
        }
        Command::HashSites { image_id, functions, image, names, out } => {
            use mercs2_exemap::annotate::{checked_image, read_functions};
            use mercs2_exemap::hashsites::{scan, ImageMemory, NamePool};
            use mercs2_exemap::images::Platform;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let text = std::fs::read_to_string(&functions).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", functions.display());
                ExitCode::from(2)
            })?;
            let file = read_functions(&text, &functions.display().to_string()).map_err(fail)?;
            let map_image = checked_image(&images, &image_id, &file).map_err(fail)?;
            let bytes = read(&image)?;
            let sha = mercs2_exemap::sha256_hex(&bytes);
            if sha != map_image.sha256 {
                return Err(fail(mercs2_exemap::Error::new(format!(
                    "{} has sha256 {sha}; images.tsv says image {image_id} is {}",
                    image.display(),
                    map_image.sha256
                ))));
            }
            let mut pool = NamePool::default();
            for p in &names {
                let t = std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", p.display());
                    ExitCode::from(2)
                })?;
                let n = pool.add_file(&t, &p.display().to_string()).map_err(fail)?;
                println!("names      {n} names from {}", p.display());
            }
            let mem = ImageMemory::of(&bytes).map_err(|e| fail(mercs2_exemap::Error::new(format!("{}: {e}", image.display()))))?;
            let s = scan(&image_id, &sha, &text, &mem, map_image.platform != Platform::Pc, &pool).map_err(fail)?;
            write(&out, s.to_jsonl(&pool).as_bytes())?;
            let known = s.values.keys().filter(|v| pool.contains(**v)).count();
            println!("pool       {} distinct hashes", pool.len());
            println!(
                "functions  {} ({} without decomp, listed in the image record)",
                s.functions,
                s.without_decomp.len()
            );
            println!("values     {} distinct constants >= 0x10000, {known} of them pool hashes", s.values.len());
            println!("data       {} pool-hash words, {} tables", s.data_hits, s.tables.len());
            println!("out        -> {}", out.display());
        }
        Command::HashJoin { image_ids, hashes, annotations, candidates, cracks } => {
            use mercs2_exemap::hashjoin::{join, read_annotations, read_hashes};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let read_text = |p: PathBuf| {
                std::fs::read_to_string(&p).map(|t| (t, p.display().to_string())).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", p.display());
                    ExitCode::from(2)
                })
            };
            let mut hs = Vec::new();
            let mut ann = std::collections::HashMap::new();
            for id in &image_ids {
                let (t, what) = read_text(hashes.join(format!("{id}.hashes.jsonl")))?;
                let h = read_hashes(&t, &what).map_err(fail)?;
                if &h.image_id != id {
                    return Err(fail(mercs2_exemap::Error::new(format!("{what} is of image {}, not {id}", h.image_id))));
                }
                hs.push(h);
                let (t, what) = read_text(annotations.join(format!("{id}.annotate.jsonl")))?;
                ann.insert(id.clone(), read_annotations(&t, &what, id).map_err(fail)?);
            }
            let j = join(&images, &hs, &ann).map_err(fail)?;
            write(&candidates, j.candidates_tsv.as_bytes())?;
            write(&cracks, j.cracks_tsv.as_bytes())?;
            let new = j.cracks.iter().filter(|c| !c.in_pool).count();
            println!(
                "consumers  {} of {} groups with two or more known values (chance tails sum to {:.2e}); {} hold an unknown value",
                j.consumers, j.groups_tested, j.consumer_tail_sum, j.groups
            );
            println!(
                "candidates {} in groups, {} in tables, {} only cross-platform invariant; {} uncracked",
                j.candidates_g, j.candidates_t, j.candidates_i, j.uncracked
            );
            println!(
                "cracks     {} values: {new} not in the pool, {} pool names corroborated by their code",
                j.cracks.len(),
                j.cracks.len() - new
            );
            println!(
                "chance     {} name comparisons: {:.3} chance matches expected",
                j.comparisons,
                j.comparisons as f64 / 4294967296.0
            );
            println!("out        -> {} , {}", candidates.display(), cracks.display());
        }
        Command::LuaCalls { functions, images: given, out } => {
            use mercs2_exemap::images::Platform;
            use mercs2_exemap::luacalls::{ppc_calls, to_tsv, x86_calls, Callers, Functions, ImageCalls};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let callers = Callers::embedded(&images).map_err(fail)?;
            let mut files = std::collections::BTreeMap::new();
            for g in &given {
                let (id, path) = g
                    .split_once('=')
                    .ok_or_else(|| fail(mercs2_exemap::Error::new(format!("--image {g:?} is not <image_id>=<file>"))))?;
                if callers.of(id).next().is_none() {
                    return Err(fail(mercs2_exemap::Error::new(format!("--image {id}: lua_callers.tsv has no caller for it"))));
                }
                files.insert(id.to_string(), PathBuf::from(path));
            }
            let missing: Vec<&str> = callers.rows.iter().map(|c| c.image_id.as_str()).filter(|id| !files.contains_key(*id)).collect();
            if !missing.is_empty() {
                return Err(fail(mercs2_exemap::Error::new(format!("no --image for {} (every image of lua_callers.tsv is required)", missing.join(", ")))));
            }
            let mut all = Vec::new();
            for c in &callers.rows {
                let path = &files[&c.image_id];
                let bytes = read(path)?;
                let image = images.image(&c.image_id).expect("lua_callers.tsv rows name images.tsv images");
                let sha = mercs2_exemap::sha256_hex(&bytes);
                if sha != image.sha256 {
                    return Err(fail(mercs2_exemap::Error::new(format!(
                        "{} has sha256 {sha}; images.tsv says image {} is {}",
                        path.display(),
                        c.image_id,
                        image.sha256
                    ))));
                }
                let fpath = functions.join(format!("{}.functions.jsonl", c.image_id));
                let text = std::fs::read_to_string(&fpath).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", fpath.display());
                    ExitCode::from(2)
                })?;
                let fns = Functions::parse(&text, &fpath.display().to_string()).map_err(fail)?;
                let (sites, calls) = match image.platform {
                    Platform::Pc => x86_calls(&bytes, &fns, c),
                    Platform::X360 | Platform::Ps3 => ppc_calls(&bytes, &fns, c),
                }
                .map_err(fail)?;
                let unread = calls.iter().filter(|k| k.name == mercs2_exemap::luacalls::Val::Unread).count();
                println!("{:<22} caller 0x{:08x}: {sites} call sites, {} rows, {unread} unread", c.image_id, c.va, calls.len());
                all.push(ImageCalls { image_id: c.image_id.clone(), sha256: sha, caller: c.va, sites, calls });
            }
            write(&out, to_tsv(&all).as_bytes())?;
            println!("out        -> {}", out.display());
        }
        Command::BindingArgs { image_id, functions, luareg, out } => {
            use mercs2_exemap::bindingargs::{image_reads, to_tsv, Readers};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let readers = Readers::embedded().map_err(fail)?;
            let mine: Vec<_> = readers.of(&image_id).collect();
            if mine.is_empty() {
                return Err(fail(mercs2_exemap::Error::new(format!("lua_readers.tsv has no reader of {image_id}"))));
            }
            let read_text = |p: &PathBuf| {
                std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", p.display());
                    ExitCode::from(2)
                })
            };
            let text = read_text(&functions)?;
            let fns = mercs2_exemap::luacalls::Functions::parse(&text, &functions.display().to_string()).map_err(fail)?;
            let file = mercs2_exemap::annotate::read_functions(&text, &functions.display().to_string()).map_err(fail)?;
            if file.image_id != image_id {
                return Err(fail(mercs2_exemap::Error::new(format!("{} is of image {}, not {image_id}", functions.display(), file.image_id))));
            }
            let reg = mercs2_exemap::lualink::parse_luareg(&read_text(&luareg)?).map_err(fail)?;
            let bindings = image_reads(&reg, &fns, &mine).map_err(fail)?;
            let read = bindings.iter().filter(|(_, _, r)| !r.is_empty()).count();
            let computed = bindings.iter().filter(|(_, _, r)| r.iter().any(|x| x.position.is_none())).count();
            write(&out, to_tsv(&image_id, &file.program_sha256, &mine, &bindings).as_bytes())?;
            println!("bindings   {} ({read} read arguments, {computed} with a computed position)", bindings.len());
            println!("out        -> {}", out.display());
        }
        Command::Tables { image_id, image, functions, exports, out } => {
            use mercs2_exemap::images::Platform;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let images = mercs2_exemap::images::Images::embedded(&catalogue).map_err(fail)?;
            let img = images.image(&image_id).ok_or_else(|| fail(mercs2_exemap::Error::new(format!("images.tsv has no image {image_id}"))))?;
            let big_endian = match img.platform {
                Platform::Pc => false,
                Platform::X360 => true,
                Platform::Ps3 => return Err(fail(mercs2_exemap::Error::new("tables reads PE images (PC, Xbox 360); a PS3 ELF is not handled"))),
            };
            let bytes = read(&image)?;
            let sha = mercs2_exemap::sha256_hex(&bytes);
            if sha != img.sha256 {
                return Err(fail(mercs2_exemap::Error::new(format!("{} has sha256 {sha}; images.tsv says {image_id} is {}", image.display(), img.sha256))));
            }
            let text = std::fs::read_to_string(&functions).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", functions.display());
                ExitCode::from(2)
            })?;
            let file = mercs2_exemap::annotate::read_functions(&text, &functions.display().to_string()).map_err(fail)?;
            if file.image_id != image_id {
                return Err(fail(mercs2_exemap::Error::new(format!("{} is of image {}, not {image_id}", functions.display(), file.image_id))));
            }
            let starts: std::collections::HashSet<u32> = file.functions.iter().map(|f| f.va).collect();
            let rtti = mercs2_exemap::matcher::Exports::load(&exports, &image_id, false).map_err(fail)?;
            let slots: std::collections::HashSet<u32> = rtti.vtables.iter().map(|v| v.vtable + 4 * v.slot as u32).collect();
            // Each section's raw bytes at its own address (the Xbox 360 `ghidra-pe` files' extents overlap, so
            // the mapped-image layout of `image::Image` is not used).
            let pe = securom_unwrap::Pe::parse(&bytes).map_err(|e| fail(mercs2_exemap::Error::new(format!("{}: PE parse: {e}", image.display()))))?;
            let mut rows = Vec::new();
            for s in pe.sections.iter().filter(|s| s.characteristics & 0x2000_0000 == 0) {
                let len = s.raw_size as usize;
                let data = bytes.get(s.raw_ptr as usize..s.raw_ptr as usize + len).ok_or_else(|| {
                    fail(mercs2_exemap::Error::new(format!("section {} runs past the end of {}", s.name, image.display())))
                })?;
                rows.extend(mercs2_exemap::tables::scan(data, pe.image_base + s.vaddr, big_endian, &starts, &slots));
            }
            write(&out, mercs2_exemap::tables::to_tsv(&image_id, &rows).as_bytes())?;
            let names: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            println!("tables     {} function pointers after {} names", rows.len(), names.len());
            println!("out        -> {}", out.display());
        }
        Command::Facts { image_id, image, functions, exports, object_cap, only, out } => {
            use mercs2_exemap::facts::{objects::{Names, Objects}, write::lines, Program};
            use mercs2_exemap::reachscan::RefKind;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let names = Names::embedded().map_err(fail)?;
            let PcScan { scan, started, callers_not_read, .. } = pc_scan(&catalogue, &image_id, &image, &functions, &exports, object_cap)?;
            let program = Program::read(&scan).map_err(fail)?;
            names.check_sites(&image_id, &program, &scan.code).map_err(fail)?;
            let address_taken = scan.refs.iter().filter(|(_, r)| r.iter().any(|r| !matches!(r.kind, RefKind::Call | RefKind::Jump))).map(|(va, _)| *va);
            let called_unseen = address_taken.chain(callers_not_read.keys().copied()).collect();
            let objects = Objects::follow(&program, &names, &image_id, &called_unseen);
            let only: std::collections::BTreeSet<u32> = only
                .iter()
                .map(|t| u32::from_str_radix(t.trim_start_matches("0x"), 16).map_err(|e| fail(mercs2_exemap::Error::new(format!("--only {t}: {e}")))))
                .collect::<Result<_, _>>()?;
            if let Some(va) = only.iter().find(|va| !program.facts.contains_key(va)) {
                return Err(fail(mercs2_exemap::Error::new(format!("0x{va:08x} is no function this command reads (it reads the ones of the program's own code block)"))));
            }
            let rows = lines(&program, &names, &objects, &image_id, &callers_not_read, (!only.is_empty()).then_some(&only));
            let mut text = serde_json::json!({ "kind": "image", "image_id": image_id, "image_sha256": mercs2_exemap::sha256_hex(&read(&image)?), "functions": rows.len() }).to_string();
            for r in &rows {
                text.push('\n');
                text.push_str(&r.to_string());
            }
            text.push('\n');
            write(&out, text.as_bytes())?;
            let checked = program.facts.values().filter(|f| f.stack_checked).count();
            println!("read       {} functions in {} rounds, {}s", program.facts.len(), program.rounds, started.elapsed().as_secs());
            println!("stack      {checked} end with the stack where it began; {} hold something not followed", program.facts.values().filter(|f| f.not_followed.is_some()).count());
            println!("out        {} functions -> {}", rows.len(), out.display());
        }
        Command::Slots { image_id, image, functions, exports, object_cap, out } => {
            let PcScan { scan, declared, starts, vtables, started, .. } = pc_scan(&catalogue, &image_id, &image, &functions, &exports, object_cap)?;
            let inv = mercs2_exemap::slots::inventory(&scan, &starts, &vtables);
            for d in &declared {
                let listed = inv.tables.get(&d.0).map_or(0, |t| t.slots.iter().filter(|s| matches!(s, mercs2_exemap::slots::Slot::Fn(_))).count());
                println!("declared   {} 0x{:08x}..0x{:08x}: {listed} of {} slots listed", d.2, d.0, d.1, (d.1 - d.0) / 4);
            }
            write(&out, mercs2_exemap::slots::to_tsv(&inv).as_bytes())?;
            let fns: usize = inv.tables.values().map(|t| t.slots.iter().filter(|s| matches!(s, mercs2_exemap::slots::Slot::Fn(_))).count()).sum();
            println!("scan       {} functions decoded, {} named data addresses, {}s", scan.ops.len(), scan.data.named.len(), started.elapsed().as_secs());
            println!("tables     {} objects ({} RTTI vtables), {fns} function pointers", inv.tables.len(), inv.tables.values().filter(|t| t.rtti).count());
            println!("out        -> {}", out.display());
        }
        Command::PortIndex { crates, functions, image, out } => {
            use mercs2_exemap::portindex::{self, Class, FunctionSpans, Kind};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let text = std::fs::read_to_string(&functions).map_err(|e| {
                eprintln!("error: cannot read {}: {e}", functions.display());
                ExitCode::from(2)
            })?;
            let file = mercs2_exemap::annotate::read_functions(&text, &functions.display().to_string()).map_err(fail)?;
            let bytes = read(&image)?;
            let sha = mercs2_exemap::sha256_hex(&bytes);
            if sha != file.program_sha256 {
                return Err(fail(mercs2_exemap::Error::new(format!(
                    "{} has sha256 {sha}; {} is of {}",
                    image.display(),
                    functions.display(),
                    file.program_sha256
                ))));
            }
            let pe = mercs2_exemap::image::Image::parse(&bytes).map_err(fail)?;
            let base = pe.pe.image_base;
            let sections: Vec<(u32, u32)> =
                pe.pe.sections.iter().map(|s| (base + s.vaddr, base + s.vaddr + s.vsize.max(s.raw_size))).collect();
            let in_image = |va: u32| sections.iter().any(|&(a, b)| va >= a && va < b);
            let roles = portindex::parse_roles(portindex::PORT_CRATES).map_err(fail)?;
            let ix = portindex::index(&crates, &roles, &FunctionSpans::new(&file), &in_image).map_err(fail)?;
            write(&out, portindex::to_tsv(&ix, &file.image_id, &crates).as_bytes())?;
            let count = |k: Kind| ix.rows.iter().filter(|r| r.kind == k).count();
            let mut fns: Vec<u32> = ix
                .rows
                .iter()
                .filter_map(|r| match r.class {
                    Class::Function => Some(r.va),
                    Class::Inside(f) => Some(f),
                    Class::Data => None,
                })
                .collect();
            fns.sort();
            fns.dedup();
            println!("crates     {} game crates, {} files", ix.crates.len(), ix.files);
            println!(
                "sites      {} (cites {}, code {}, unported {}, stand-in {})",
                ix.rows.len(),
                count(Kind::Cites),
                count(Kind::Code),
                count(Kind::Unported),
                count(Kind::StandIn)
            );
            println!("functions  {} named at their start or inside", fns.len());
            println!("out        -> {}", out.display());
        }
        Command::Reach(args) | Command::Traces(args) => {
            let ReachArgs { functions, image, rtti, luareg, links, tables, port_index, classification, systems, runs, carry_from, root, hits_from, out, holes, residue, frontier, seeds, seed_evidence, seed_refused, unread_slots, control, runtime_image, no_code_pointers, object_cap, created, created_kinds, created_bad, before_functions, fragments, assume_created, traces_dir, sample, seed } = *args;
            use mercs2_exemap::reach;
            use std::collections::{BTreeMap, BTreeSet};
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let text = |p: &Path| {
                std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", p.display());
                    ExitCode::from(2)
                })
            };
            let ftext = text(&functions)?;
            let header: serde_json::Value =
                serde_json::from_str(ftext.lines().next().unwrap_or("")).map_err(|e| fail(mercs2_exemap::Error::new(format!("{}: first line: {e}", functions.display()))))?;
            let bytes = read(&image)?;
            let sha = mercs2_exemap::sha256_hex(&bytes);
            if header["program_sha256"].as_str() != Some(sha.as_str()) {
                return Err(fail(mercs2_exemap::Error::new(format!("{} has sha256 {sha}; {} is of {}", image.display(), functions.display(), header["program_sha256"]))));
            }
            let pe = mercs2_exemap::image::Image::parse(&bytes).map_err(fail)?;
            let image_id = header["image_id"].as_str().unwrap_or("").to_string();
            let declared = mercs2_exemap::functiontables::for_image(&mercs2_exemap::functiontables::embedded().map_err(fail)?, &image_id);
            let entry = pe.pe.image_base + pe.pe.entry;
            let functions_map = reach::parse_functions(&ftext, &functions.display().to_string()).map_err(fail)?;
            let luareg_fns = reach::parse_luareg(&text(&luareg)?, &luareg.display().to_string()).map_err(fail)?;
            let luareg_slot_rows = reach::parse_luareg_slots(&text(&luareg)?, &luareg.display().to_string()).map_err(fail)?;
            let (link_rows, resolved) = reach::parse_links(&text(&links)?, &links.display().to_string()).map_err(fail)?;
            let tab = mercs2_exemap::tables::parse_tsv(&text(&tables)?, &tables.display().to_string()).map_err(fail)?;
            let mut inp = reach::Inputs {
                vtables: reach::parse_rtti(&text(&rtti)?, &rtti.display().to_string()).map_err(fail)?,
                table_slots: tab.iter().map(|t| (t.record + t.offset, t.function)).collect(),
                census: BTreeMap::new(),
                luareg: luareg_fns.iter().copied().collect(),
                functions: functions_map,
                roots: Vec::new(),
                scan: None,
                luareg_slots: BTreeSet::new(),
                text_block: String::new(),
                declared: declared.clone(),
            };
            // The entry point may be inside a function.
            let entry_fn = inp.functions.range(..=entry).next_back().filter(|(v, f)| entry < **v + f.size.max(1)).map(|(v, _)| *v);
            let Some(entry_function) = entry_fn else {
                return Err(fail(mercs2_exemap::Error::new(format!("the entry point 0x{entry:08x} is in no function of the export"))));
            };
            // The program's own code is the block with most functions; any one of them says where its section is.
            let mut per_block: BTreeMap<&str, usize> = BTreeMap::new();
            for f in inp.functions.values() {
                *per_block.entry(f.block.as_str()).or_default() += 1;
            }
            let text_block = per_block.iter().max_by_key(|(_, n)| **n).map(|(b, _)| b.to_string()).unwrap_or_default();
            let text_probe = inp.functions.values().find(|f| f.block == text_block).map_or(entry, |f| f.va);
            inp.text_block = text_block.clone();
            inp.roots.push(("entry".to_string(), entry_function));
            if let Some(p) = &assume_created {
                use mercs2_exemap::reachscan::{decode_function, CodeMap};
                let code = CodeMap::from_image(&pe);
                let before: BTreeSet<u32> = inp.functions.keys().copied().collect();
                for (i, l) in text(p)?.lines().enumerate() {
                    let va = u32::from_str_radix(l.trim(), 16).map_err(|e| fail(mercs2_exemap::Error::new(format!("{} line {}: {e}", p.display(), i + 1))))?;
                    if before.contains(&va) {
                        return Err(fail(mercs2_exemap::Error::new(format!("{} line {}: 0x{va:08x} is a function of the export already", p.display(), i + 1))));
                    }
                    let o = decode_function(&code, va, &|a| before.contains(&a));
                    let end = o.ranges.iter().find(|r| r.0 <= va && va < r.1).map_or(va + 1, |r| r.1);
                    inp.functions.insert(va, reach::Function { va, name: format!("FUN_{va:08x}"), block: text_block.clone(), size: end - va, ..Default::default() });
                }
            }
            {
                let starts: BTreeSet<u32> = inp.functions.keys().copied().collect();
                let text_funcs: Vec<u32> = inp.functions.values().filter(|f| f.block == text_block).map(|f| f.va).collect();
                let boundaries: Vec<u32> = inp.vtables.keys().flat_map(|v| [*v, v.wrapping_sub(4)]).collect();
                let started = std::time::Instant::now();
                let mut scan = mercs2_exemap::reachscan::Scan::build(mercs2_exemap::reachscan::CodeMap::from_image(&pe), &starts, &text_funcs, &boundaries, object_cap, text_probe);
                scan.declare(&declared);
                scan.code_pointers = !no_code_pointers;
                scan.image_base = pe.pe.image_base;
                // In-memory captures of this build: every executable section of the capture must equal the image's
                // for 99% of its pages (the pages that differ are the slots the running game writes).
                for p in &runtime_image {
                    let b = read(p)?;
                    let mut summary = Vec::new();
                    let mut ok = true;
                    for s in scan.code.secs.iter().filter(|s| s.exec) {
                        let (mut same, mut pages) = (0usize, 0usize);
                        let mut a = s.start;
                        while a < s.end() {
                            let n = (s.end() - a).min(4096) as usize;
                            let k = (a - scan.image_base) as usize;
                            pages += 1;
                            if b.get(k..k + n) == scan.code.slice(a, n) {
                                same += 1;
                            }
                            a += 4096;
                        }
                        summary.push(format!("{} {same}/{pages}", s.name));
                        ok &= same * 100 >= pages * 99;
                    }
                    eprintln!("runtime image {}: pages equal to the image's, per executable section: {}", p.display(), summary.join(", "));
                    if !ok {
                        return Err(fail(mercs2_exemap::Error::new(format!("{} is not an in-memory image of this build: an executable section differs in more than 1% of its pages", p.display()))));
                    }
                    scan.runtime.push(b);
                }
                // Each luareg row's function sits in its table as `{name pointer, function}`, normally at
                // `table + 8 * index + 4`. A table that holds entries of other namespaces between a namespace's rows has
                // it further on: the row's slot is the first dword at or after that holding the function whose
                // preceding dword points to the row's name. A row with no such dword is an error.
                let cstr = |a: u32| -> Option<Vec<u8>> { scan.code.slice(a, 96).map(|b| b.iter().copied().take_while(|c| *c != 0).collect()) };
                let named = |slot: u32, name: &str| scan.code.u32_at(slot.wrapping_sub(4)).and_then(&cstr).is_some_and(|s| s == name.as_bytes());
                let mut slots: BTreeSet<u32> = BTreeSet::new();
                let (mut plain, mut moved) = (0, 0);
                for (s, f, name) in &luareg_slot_rows {
                    if scan.code.u32_at(*s) == Some(*f) && named(*s, name) {
                        slots.insert(*s);
                        plain += 1;
                    } else if let Some(a) = (1..256).map(|k| *s + 4 * k).find(|a| scan.code.u32_at(*a) == Some(*f) && named(*a, name)) {
                        slots.insert(a);
                        moved += 1;
                    } else {
                        return Err(fail(mercs2_exemap::Error::new(format!("luareg row {name:?} (0x{f:08x}): no dword within 1 KB after 0x{s:08x} holds that function after a pointer to its name"))));
                    }
                }
                eprintln!("luareg slots: {} rows; {plain} at table+8*index+4, {moved} further on in their table; every one is preceded by a pointer to the row's name", luareg_slot_rows.len());
                inp.luareg_slots = slots;
                eprintln!("scan: {} .text functions decoded, {} named data addresses, {}s", scan.ops.len(), scan.data.named.len(), started.elapsed().as_secs());
                inp.scan = Some(std::rc::Rc::new(scan));
            }
            let mut seen = BTreeSet::new();
            let mut binding_roots: Vec<(String, u32)> = Vec::new();
            for (name, f) in &resolved {
                if seen.insert(*f) {
                    binding_roots.push((format!("lua:{name}"), *f));
                }
            }
            for r in &root {
                let (label, va) = r
                    .split_once('=')
                    .and_then(|(l, v)| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok().map(|v| (l, v)))
                    .ok_or_else(|| fail(mercs2_exemap::Error::new(format!("--root {r:?} is not label=0xVA"))))?;
                inp.roots.push((label.to_string(), va));
            }
            binding_roots.sort_by_key(|r| r.1);
            inp.roots.extend(binding_roots);
            if traces_mode && traces_dir.is_none() {
                eprintln!("error: exemap traces needs --traces-dir");
                return Err(ExitCode::from(2));
            }
            let o = reach::walk(&inp);
            if let Some(dir) = &traces_dir {
                mercs2_exemap::traces::write(&inp, &o, &image_id, dir, sample, seed).map_err(fail)?;
            }

            let (ids, module_system) = reach::parse_systems(&text(&systems)?).map_err(fail)?;
            let mut sub = reach::parse_classification(&text(&classification)?).map_err(fail)?;
            let mut port = reach::parse_port_index(&text(&port_index)?).map_err(fail)?;
            if let Some(p) = &carry_from {
                let pairs = reach::parse_pairs(&text(p)?, &p.display().to_string()).map_err(fail)?;
                let (s2, sd) = reach::carry(&sub, &pairs);
                let (p2, pd) = reach::carry(&port, &pairs);
                println!("carried through {}: classification {} -> {} rows ({sd} unpaired), port index {} -> {} rows ({pd} unpaired)", p.display(), sub.len(), s2.len(), port.len(), p2.len());
                (sub, port) = (s2, p2);
            }
            let system_of = |va: u32| -> (String, String) {
                match sub.get(&va) {
                    Some(s) => (module_system.get(s).cloned().unwrap_or_else(|| "unassigned".to_string()), s.clone()),
                    None => ("unassigned".to_string(), "-".to_string()),
                }
            };
            let port_of = |va: u32| -> &'static str { port.get(&va).copied().unwrap_or("none") };
            write(&out, reach::to_tsv(&inp, &o, &system_of, &port_of).as_bytes())?;

            let n = |c: &str| o.class.values().filter(|x| x.name() == c).count();
            println!("== checks");
            println!("luareg rows {}; distinct functions {}; link rows resolved {}; distinct functions {}", luareg_fns.len(), inp.luareg.len(), resolved.len(), seen.len());
            println!("link rows total {link_rows}");
            println!("entry      image 0x{entry:08x}, function {}", entry_fn.map_or("none".to_string(), |f| format!("0x{f:08x}")));
            println!("roots      {} ({} missing from the export)", inp.roots.len(), o.roots_missing.len());
            println!("== classes  functions {}", inp.functions.len());
            println!("reached {} lua-registered {} below-lua-registered {} address-taken {} unreferenced {}", n("reached"), n("lua-registered"), n("below-lua-registered"), n("address-taken"), n("unreferenced"));
            println!("reached addresses with no function in the export, below lua-registered {}", o.external_below.len());
            println!("reached addresses with no function in the export {}", o.external.len());
            println!("bodies read from the dumps {}; reached addresses no dump holds {}", o.bodies_read, o.bodies_unread.len());
            println!("== walk evidence");
            println!("scalar operands (byte, word or float reads into data) that name no object: {}; declared-table entries that are no code address: {}", o.scalar_operands, o.declared_skipped.len());
            println!("vtables {} live {}; class tokens with no rtti class {}; vftable_<addr> tokens with no vtable {}", inp.vtables.len(), o.live_vtables.len(), o.unknown_class_refs.len(), o.unknown_addr_refs.len());
            println!("walked functions with no decomp {}; unresolved (? / *stack:) calls {}; *0x calls no slot explains {}", o.no_decomp_reached, o.unresolved_calls, o.unresolved_indirect);
            println!("decoder: instructions that did not decode {}; switch tables read {}; export callees the decoder lacks {}; code addresses named that start no function {}", o.decode_invalid, o.switch_tables, o.export_only_calls, o.code_values_not_starts);
            if let Some(sc) = inp.scan.as_deref() {
                let starts: BTreeSet<u32> = inp.functions.keys().copied().collect();
                let (n, k) = sc.start_rule_recall(&starts);
                println!("start rule (16-aligned, after padding or ret, decodes): {k} of {n} export .text function starts satisfy it");
            }
            if let Some(sc) = inp.scan.as_deref() {
                let call_targets: std::collections::HashSet<u32> = sc.ops.values().chain(o.external_ops.values()).flat_map(|x| x.calls.iter().chain(&x.jumps).map(|e| e.1)).collect();
                let mut by_kind: BTreeMap<String, (usize, usize)> = BTreeMap::new();
                for (va, r) in &o.external {
                    let kind = r.via.split(' ').next().unwrap_or("").to_string();
                    if kind.ends_with("-code") {
                        let e = by_kind.entry(kind).or_default();
                        e.0 += 1;
                        if call_targets.contains(va) {
                            e.1 += 1;
                        }
                    }
                }
                let exp_calls = inp.functions.keys().filter(|v| sc.in_text(**v) && call_targets.contains(v)).count();
                let exp_text = inp.functions.keys().filter(|v| sc.in_text(**v)).count();
                println!("code addresses accepted by the start rule, by edge (addresses, also a decoded call/jmp target): {by_kind:?}; export .text starts that are a decoded call/jmp target: {exp_calls} of {exp_text}");
            }
            let fi: Vec<u32> = inp.scan.as_ref().map(|s| s.funcinfos.clone()).unwrap_or_default();
            let fi_live = fi.iter().filter(|a| o.live_objects.keys().any(|k| k == *a) || o.live_objects.range(..=**a).next_back().is_some_and(|(k, _)| **a - k < object_cap)).count();
            println!("data: live objects {}; FuncInfo magics in data {} (in or at a live object {}); FuncInfo chains walked {}; object cap {object_cap} bytes", o.live_objects.len(), fi.len(), fi_live, o.eh_funcinfo);
            println!("slots: {} reached `jmp [slot]` functions hold only SecuROM stubs in the image and in {} runtime image(s): their bodies are in no capture", o.unread_slots.len(), runtime_image.len());
            let mut us = String::from("function\tsite\tslot\tcode_words_seen\n");
            for (f, (site, slot, n)) in &o.unread_slots {
                us.push_str(&format!("0x{f:08x}\t0x{site:08x}\t0x{slot:08x}\t{n}\n"));
            }
            write(&unread_slots, us.as_bytes())?;
            let reached_by_root: BTreeMap<&str, usize> = o.class.values().filter_map(|c| if let reach::Class::Reached(r) = c { Some(if r.root == "entry" { "entry" } else { "lua" }) } else { None }).fold(BTreeMap::new(), |mut m, k| { *m.entry(k).or_default() += 1; m });
            println!("reached by first root: {reached_by_root:?}");
            let mut vias: BTreeMap<String, usize> = BTreeMap::new();
            for c in o.class.values() {
                if let reach::Class::Reached(r) = c {
                    *vias.entry(r.via.split(' ').next().unwrap_or("").to_string()).or_default() += 1;
                }
            }
            println!("reached by first edge kind: {vias:?}");
            let mut blocks: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
            for (va, f) in &inp.functions {
                let e = blocks.entry(f.block.as_str()).or_default();
                e.0 += 1;
                if matches!(o.class[va], reach::Class::Reached(_)) {
                    e.1 += 1;
                }
            }
            println!("reached by block (functions, reached): {blocks:?}");

            println!("== per system (subsystem labels of CLASSIFICATION.csv, grouped by systems.json)");
            let states = ["none", "test-only", "unported", "stand-in", "partial", "cited", "named-in-code"];
            let mut rows: Vec<String> = ids.clone();
            rows.push("unassigned".to_string());
            println!("system\tfunctions\treached\tlua-registered\tbelow-lua-registered\taddress-taken\tunreferenced\t{}", states.map(|s| format!("reached+{s}")).join("\t"));
            let (mut tot, mut totp) = ([0usize; 6], [0usize; 7]);
            for id in &rows {
                let mut c = [0usize; 6];
                let mut p = [0usize; 7];
                for (&va, cl) in &o.class {
                    if system_of(va).0 != *id {
                        continue;
                    }
                    c[0] += 1;
                    c[match cl { reach::Class::Reached(_) => 1, reach::Class::LuaRegistered(_) => 2, reach::Class::BelowLuaRegistered(_) => 3, reach::Class::AddressTaken(_) => 4, reach::Class::Unreferenced => 5 }] += 1;
                    if matches!(cl, reach::Class::Reached(_)) {
                        let st = port_of(va);
                        p[states.iter().position(|s| *s == st).unwrap_or(0)] += 1;
                    }
                }
                for i in 0..6 { tot[i] += c[i]; }
                for i in 0..7 { totp[i] += p[i]; }
                println!("{id}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", c[0], c[1], c[2], c[3], c[4], c[5], p.map(|x| x.to_string()).join("\t"));
            }
            println!("total\t{}\t{}\t{}\t{}\t{}\t{}\t{}", tot[0], tot[1], tot[2], tot[3], tot[4], tot[5], totp.map(|x| x.to_string()).join("\t"));
            let unassigned_labels: BTreeMap<String, usize> = inp.functions.keys().filter(|v| system_of(**v).0 == "unassigned").fold(BTreeMap::new(), |mut m, v| { *m.entry(system_of(*v).1).or_default() += 1; m });
            println!("unassigned labels {unassigned_labels:?}");

            println!("== holes");
            let files = reach::find_hits(&runs).map_err(fail)?;
            let mut hits: BTreeMap<u32, u64> = BTreeMap::new();
            for f in &files {
                for (va, c) in reach::parse_hits(&text(f)?, &f.display().to_string()).map_err(fail)? {
                    *hits.entry(va).or_default() += c;
                }
            }
            if let Some(p) = &hits_from {
                let pairs = reach::parse_pairs(&text(p)?, &p.display().to_string()).map_err(fail)?;
                let ran_before = hits.values().filter(|c| **c > 0).count();
                let mut moved: BTreeMap<u32, u64> = BTreeMap::new();
                let mut unpaired = 0;
                for (va, c) in &hits {
                    match pairs.get(va) {
                        Some(b) => *moved.entry(*b).or_default() += c,
                        None => {
                            if *c > 0 {
                                unpaired += 1;
                            }
                        }
                    }
                }
                println!("CROSS-IMAGE (INFERRED): the runs were taken on another image; {ran_before} executed addresses translated through {}: {} paired, {unpaired} with no pair", p.display(), moved.values().filter(|c| **c > 0).count());
                hits = moved;
            }
            let ran = hits.values().filter(|c| **c > 0).count();
            let hs = reach::holes(&inp, &o, &hits);
            let mut t = String::from("va\tname\tcalls\tclass\tcause\thead\twhat_would_reach_it\tbytes\n");
            for h in &hs {
                t.push_str(&format!("0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", h.va, h.name, h.calls, h.class.unwrap_or("not-a-function"), h.cause, h.head, h.what_would_reach_it, h.bytes));
            }
            let mut by_cause: BTreeMap<&str, usize> = BTreeMap::new();
            for h in &hs {
                *by_cause.entry(h.cause.as_str()).or_default() += 1;
            }
            println!("holes by cause {by_cause:?}");
            write(&holes, t.as_bytes())?;
            println!("hits files {}; addresses with calls above 0: {ran}; holes {} (heads {})", files.len(), hs.len(), hs.iter().filter(|h| h.head).count());
            println!("== residue (unreached functions a decoded call, operand or data dword holds)");
            let rs = reach::residue(&inp, &o);
            let mut rt = String::from("va\tblock\tclass\tcause\tholders\n");
            let mut by_res: BTreeMap<(&str, &str), usize> = BTreeMap::new();
            for r in &rs {
                rt.push_str(&format!("0x{:08x}\t{}\t{}\t{}\t{}\n", r.va, r.block, r.class, r.cause, r.holders));
                *by_res.entry((r.block.as_str(), r.cause.as_str())).or_default() += 1;
            }
            write(&residue, rt.as_bytes())?;
            for ((b, c), k) in &by_res {
                println!("residue\t{b}\t{c}\t{k}");
            }
            println!("residue rows {}", rs.len());
            let (nf_counts, nf_sample) = reach::nofunction_sites(&inp, &o);
            println!("export caller sites in no function: {nf_counts:?}");
            println!("  first not-decoded-in-reached-function (site, callee, nearest function): {nf_sample:x?}");
            println!("== frontier (nodes of the unreached graph nothing points at)");
            let (heads, orphans) = reach::frontier(&inp, &o);
            let mut ft = String::from("kind\tva\tplace\tfunctions_below\n");
            let mut by_head: BTreeMap<(&str, &str), (usize, usize)> = BTreeMap::new();
            for h in &heads {
                ft.push_str(&format!("{}\t0x{:08x}\t{}\t{}\n", h.kind, h.va, h.place, h.below));
                let e = by_head.entry((h.kind, h.place.as_str())).or_default();
                e.0 += 1;
                e.1 += h.below;
            }
            write(&frontier, ft.as_bytes())?;
            for ((k, p), (n, b)) in &by_head {
                println!("head\t{k}\t{p}\t{n}\tbelow-sum {b}");
            }
            println!("heads {}; unreached functions in a cycle no head enters {orphans}", heads.len());
            println!("== seeds (reached .text addresses with no export function)");
            let mut refused: BTreeMap<u32, String> = BTreeMap::new();
            if let Some(p) = &seed_refused {
                for (i, l) in text(p)?.lines().enumerate() {
                    let (va, why) = l.split_once('\t').and_then(|(v, w)| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok().map(|v| (v, w.to_string()))).ok_or_else(|| fail(mercs2_exemap::Error::new(format!("{} line {}: not va<TAB>reason", p.display(), i + 1))))?;
                    refused.insert(va, why);
                }
            }
            let seed_rows = reach::seeds(&inp, &o, &refused);
            let mut sev = String::from("va\tkind\tin_list\tnot_listed\tvia\tpreceded_by\tends_in\tnearest_export_before\tinside_export_function\n");
            let mut start_list = String::new();
            let mut seed_counts: BTreeMap<(String, bool), usize> = BTreeMap::new();
            for r in &seed_rows {
                sev.push_str(&format!("0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", r.va, r.kind, if r.listed { "yes" } else { "no" }, if r.listed { "-" } else { r.not_listed.as_str() }, r.via, r.preceded, r.ends, r.before, r.inside.map_or("-".to_string(), |f| format!("0x{f:08x}"))));
                if r.listed {
                    start_list.push_str(&format!("{:08x}\n", r.va));
                }
                *seed_counts.entry((r.kind.clone(), r.listed)).or_default() += 1;
            }
            write(&seeds, start_list.as_bytes())?;
            write(&seed_evidence, sev.as_bytes())?;
            for ((k, l), n) in &seed_counts {
                println!("seed\t{k}\t{}\t{n}", if *l { "listed" } else { "not listed" });
            }
            println!("seeds listed {} of {} candidates", seed_rows.iter().filter(|r| r.listed).count(), seed_rows.len());
            println!("== control (functions nothing in the image references)");
            let ctl = reach::unreferenced_control(&inp, &o);
            let mut ct = String::from("va\tblock\tclass\troot\tvia\n");
            let mut by_ctl: BTreeMap<(String, bool), usize> = BTreeMap::new();
            for va in &ctl {
                let (root, via, reached_it) = match &o.class[va] {
                    reach::Class::Reached(r) => (r.root.clone(), r.via.clone(), true),
                    _ => ("-".to_string(), "-".to_string(), false),
                };
                ct.push_str(&format!("0x{va:08x}\t{}\t{}\t{root}\t{via}\n", inp.functions[va].block, o.class[va].name()));
                *by_ctl.entry((inp.functions[va].block.clone(), reached_it)).or_default() += 1;
            }
            write(&control, ct.as_bytes())?;
            println!("control functions {} ({:?} by (block, reached))", ctl.len(), by_ctl);
            if created.is_some() != created_kinds.is_some() || created.is_some() != created_bad.is_some() {
                return Err(fail(mercs2_exemap::Error::new("--created, --created-kinds and --created-bad go together")));
            }
            if before_functions.is_some() != fragments.is_some() || (fragments.is_some() && created.is_none()) {
                return Err(fail(mercs2_exemap::Error::new("--before-functions and --fragments go together and need --created")));
            }
            if let (Some(c), Some(k), Some(bad)) = (&created, &created_kinds, &created_bad) {
                use mercs2_exemap::reachcheck;
                let Some(sc) = inp.scan.as_deref() else { return Err(fail(mercs2_exemap::Error::new("no scan"))) };
                let cond = reachcheck::conditional_targets(sc.ops.iter().chain(o.external_ops.iter()));
                let list: Vec<u32> = text(c)?
                    .lines()
                    .enumerate()
                    .map(|(i, l)| u32::from_str_radix(l.trim(), 16).map_err(|e| fail(mercs2_exemap::Error::new(format!("{} line {}: {e}", c.display(), i + 1)))))
                    .collect::<Result<_, _>>()?;
                let mut kinds: BTreeMap<u32, String> = BTreeMap::new();
                for (i, l) in text(k)?.lines().enumerate().skip(1) {
                    let f: Vec<&str> = l.split('\t').collect();
                    let va = f.first().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                    let (Some(va), Some(kind)) = (va, f.get(1)) else {
                        return Err(fail(mercs2_exemap::Error::new(format!("{} line {}: not va<TAB>kind", k.display(), i + 1))));
                    };
                    kinds.insert(va, kind.to_string());
                }
                let mut t = String::from("va\tkind\trule\tbytes\n");
                let mut by_rule: BTreeMap<(String, &str), usize> = BTreeMap::new();
                // Every non-null entry of a declared function table is a start by definition: no refusal applies.
                let declared_entries: BTreeSet<u32> = inp.declared.iter().flat_map(|d| (d.0..d.1).step_by(4).filter_map(|a| sc.code.u32_at(a)).filter(|v| *v != 0)).collect();
                for va in &list {
                    if declared_entries.contains(va) && inp.functions.contains_key(va) {
                        continue;
                    }
                    let kind = kinds.get(va).cloned().unwrap_or_else(|| "unknown".to_string());
                    let size = inp.functions.get(va).map(|f| f.size);
                    let (rule, bytes) = if size.is_none() {
                        ("no-export-function", String::new())
                    } else if let Some(f) = reachcheck::start_flaw(sc, *va, &kind, size, &cond) {
                        (f.rule, f.bytes)
                    } else if reachcheck::is_id_stub(sc, *va) {
                        ("securom-id-stub", String::new())
                    } else {
                        continue;
                    };
                    t.push_str(&format!("0x{va:08x}\t{kind}\t{rule}\t{bytes}\n"));
                    *by_rule.entry((kind, rule)).or_default() += 1;
                }
                write(bad, t.as_bytes())?;
                println!("created    {} starts checked; fail by (kind, rule): {:?} -> {}", list.len(), by_rule, bad.display());
                if let (Some(bf), Some(fp)) = (&before_functions, &fragments) {
                    let before = reach::parse_functions(&text(bf)?, &bf.display().to_string()).map_err(fail)?;
                    let made_by_ghidra: Vec<(u32, u32)> = inp.functions.values().filter(|f| f.block == inp.text_block && !before.contains_key(&f.va) && !list.contains(&f.va)).map(|f| (f.va, f.size)).collect();
                    let spans = reachcheck::Spans::new(sc.ops.iter().chain(o.external_ops.iter()));
                    let sizes: BTreeMap<u32, u32> = inp.functions.values().map(|f| (f.va, f.size)).collect();
                    let ranges: BTreeMap<u32, Vec<(u32, u32)>> = sc.ops.iter().chain(o.external_ops.iter()).map(|(f, ops)| (*f, ops.ranges.clone())).collect();
                    let jumps: BTreeMap<u32, Vec<u32>> = sc.ops.iter().chain(o.external_ops.iter()).map(|(f, ops)| (*f, ops.jumps.iter().map(|j| j.1).collect())).collect();
                    let frags = reachcheck::fragments(&made_by_ghidra, &sizes, &ranges, &spans, &jumps, &|a| sc.looks_like_start(a));
                    let mut ft = String::from("fragment\tisland\tcuts\tcut_export_size\tcut_decoded_end\tfragment_size\tlabel\n");
                    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
                    for f in &frags {
                        let label = if reachcheck::after_slot_jump(sc, &sizes, f.va).is_some() { "after-slot-jump" } else { "fragment" };
                        *counts.entry(label).or_default() += 1;
                        ft.push_str(&format!("0x{:08x}\t{}\t0x{:08x}\t{}\t0x{:08x}\t{}\t{label}\n", f.va, f.island.map_or("-".to_string(), |i| format!("0x{i:08x}")), f.cut, f.cut_size, f.cut_decoded_end, f.size));
                    }
                    // A made function that follows a `jmp [slot]` and cuts nothing: the body of a thunked function.
                    for (va, size) in &made_by_ghidra {
                        if frags.iter().any(|f| f.va == *va) {
                            continue;
                        }
                        if let Some(g) = reachcheck::after_slot_jump(sc, &sizes, *va) {
                            *counts.entry("after-slot-jump").or_default() += 1;
                            ft.push_str(&format!("0x{va:08x}\t-\t0x{g:08x}\t{}\t-\t{size}\tafter-slot-jump\n", sizes[&g]));
                        }
                    }
                    println!("fragments  by label {counts:?}");
                    write(fp, ft.as_bytes())?;
                    println!("analysis   {} functions in the text block made by Ghidra's analysis after the list; {} cut another function short -> {}", made_by_ghidra.len(), frags.len(), fp.display());
                }
            }
            println!("out        -> {}", out.display());
            println!("holes      -> {}", holes.display());
            println!("residue    -> {}", residue.display());
            println!("control    -> {}", control.display());
        }
        Command::ReachCompare(args) => {
            use mercs2_exemap::{reach, reachcmp};
            use std::collections::BTreeMap;
            let ReachCompareArgs { a_reach, b_reach, a_seeds, b_seeds, a_image, b_image, pairs, out_classes, out_seeds } = *args;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(1)
            };
            let text = |p: &Path| {
                std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", p.display());
                    ExitCode::from(2)
                })
            };
            let pairs_map = reach::parse_pairs(&text(&pairs)?, &pairs.display().to_string()).map_err(fail)?;
            let ra = reachcmp::parse_reach(&text(&a_reach)?, &a_reach.display().to_string()).map_err(fail)?;
            let rb = reachcmp::parse_reach(&text(&b_reach)?, &b_reach.display().to_string()).map_err(fail)?;
            let c = reachcmp::compare_classes(&ra, &rb, &pairs_map);
            println!("== classes along {}: {} pairs compared, {} functions with no paired row, {} disagree", pairs.display(), c.matrix.values().sum::<usize>(), c.unpaired, c.disagreements.len());
            for ((x, y), n) in &c.matrix {
                println!("pair\t{x}\t{y}\t{n}");
            }
            let mut t = String::from("va_a\tva_b\tname_a\tclass_a\tclass_b\tblock_a\tblock_b\troot_a\troot_b\tvia_a\tvia_b\n");
            let mut by_kind: BTreeMap<(String, String, String, String), usize> = BTreeMap::new();
            for d in &c.disagreements {
                t.push_str(&format!("0x{:08x}\t0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", d.a.va, d.b.va, d.a.name, d.a.class, d.b.class, d.a.block, d.b.block, d.a.root, d.b.root, d.a.via, d.b.via));
                let kind = |v: &str| v.split(' ').next().unwrap_or("").to_string();
                *by_kind.entry((d.a.class.clone(), d.b.class.clone(), kind(&d.a.via), kind(&d.b.via))).or_default() += 1;
            }
            write(&out_classes, t.as_bytes())?;
            for ((x, y, vx, vy), n) in &by_kind {
                println!("disagree\t{x}\t{y}\tvia {vx} | {vy}\t{n}");
            }
            // Seeds, by position.
            let sa = reachcmp::parse_seeds(&text(&a_seeds)?, &a_seeds.display().to_string()).map_err(fail)?;
            let sb = reachcmp::parse_seeds(&text(&b_seeds)?, &b_seeds.display().to_string()).map_err(fail)?;
            let (ba, bb) = (read(&a_image)?, read(&b_image)?);
            let (ia, ib) = (mercs2_exemap::image::Image::parse(&ba).map_err(fail)?, mercs2_exemap::image::Image::parse(&bb).map_err(fail)?);
            let (ca, cb) = (mercs2_exemap::reachscan::CodeMap::from_image(&ia), mercs2_exemap::reachscan::CodeMap::from_image(&ib));
            let lead = |c: &mercs2_exemap::reachscan::CodeMap, va: u32| c.slice(va, 16).map(<[u8]>::to_vec);
            let fwd = reachcmp::pair_seeds(&sa, &sb, &pairs_map, &|v| lead(&ca, v), &|v| lead(&cb, v));
            let mut inverse: BTreeMap<u32, u32> = BTreeMap::new();
            for (a, b) in &pairs_map {
                inverse.entry(*b).or_insert(*a);
            }
            let back = reachcmp::pair_seeds(&sb, &sa, &inverse, &|v| lead(&cb, v), &|v| lead(&ca, v));
            let mut st = String::from("side\tseed\tkind\tanchor\tdistance\ttwin\tpairing\tnote\n");
            let mut counts: BTreeMap<(&str, String), usize> = BTreeMap::new();
            for (side, rows) in [("a", &fwd), ("b", &back)] {
                for r in rows {
                    let (pairing, note) = match &r.pairing {
                        reachcmp::Pairing::Clean => ("clean".to_string(), "-".to_string()),
                        reachcmp::Pairing::Mismatch => ("mismatch".to_string(), "twin is a seed, leading bytes differ".to_string()),
                        reachcmp::Pairing::NoTwin(why) => ("no-twin".to_string(), (*why).to_string()),
                    };
                    *counts.entry((side, format!("{pairing} {note}"))).or_default() += 1;
                    st.push_str(&format!(
                        "{side}\t0x{:08x}\t{}\t{}\t{}\t{}\t{pairing}\t{note}\n",
                        r.a,
                        r.kind,
                        r.anchor.map_or("-".to_string(), |(f, _)| format!("0x{f:08x}")),
                        r.anchor.map_or("-".to_string(), |(_, d)| format!("0x{d:x}")),
                        r.twin.map_or("-".to_string(), |t| format!("0x{t:08x}"))
                    ));
                }
            }
            write(&out_seeds, st.as_bytes())?;
            println!("== seeds paired by position ({} listed in a, {} listed in b)", fwd.len(), back.len());
            for ((side, what), n) in &counts {
                println!("seedpair\t{side}\t{what}\t{n}");
            }
        }
        Command::PortDiff { base, tip, accepted, out } => {
            use mercs2_exemap::portdiff;
            use mercs2_exemap::portindex::Kind;
            let fail = |e: mercs2_exemap::Error| {
                eprintln!("error: {e}");
                ExitCode::from(2)
            };
            let text = |p: &Path| {
                std::fs::read_to_string(p).map_err(|e| {
                    eprintln!("error: cannot read {}: {e}", p.display());
                    ExitCode::from(2)
                })
            };
            let base_rows = portdiff::parse(&text(&base)?, &base.display().to_string()).map_err(fail)?;
            let tip_rows = portdiff::parse(&text(&tip)?, &tip.display().to_string()).map_err(fail)?;
            let accepted = match &accepted {
                Some(p) => portdiff::parse_accepted(&text(p)?, &p.display().to_string()).map_err(fail)?,
                None => Default::default(),
            };
            let changes = portdiff::diff(&base_rows, &tip_rows);
            write(&out, portdiff::to_tsv(&changes, &accepted, &base.display().to_string(), &tip.display().to_string()).as_bytes())?;
            let count = |added: bool, k: Kind| changes.iter().filter(|c| c.added == added && c.row.kind == k).count();
            let refused: Vec<_> = changes.iter().filter(|c| portdiff::refused(c, &accepted)).collect();
            println!("stand-in   +{} -{}", count(true, Kind::StandIn), count(false, Kind::StandIn));
            println!("unported   +{} -{}", count(true, Kind::Unported), count(false, Kind::Unported));
            println!("out        -> {}", out.display());
            if !refused.is_empty() {
                for c in &refused {
                    eprintln!("refused: stand-in 0x{:08x} at {}:{} {}", c.row.va, c.row.file, c.row.line, c.row.item);
                }
                eprintln!("error: the tip adds {} stand-in site(s) the accepted table does not hold", refused.len());
                return Err(ExitCode::from(1));
            }
        }
    }
    Ok(())
}

/// Read one build for `propose`: its functions export (checked against `expected` and its sha256 in
/// `images`) and its hash-sites file, into functions with their strings and constants attached.
fn read_build_list(
    functions: &Path,
    hashes: &Path,
    expected: &str,
    images: &mercs2_exemap::images::Images,
) -> Result<Vec<mercs2_exemap::propose::reading::Function>, ExitCode> {
    mercs2_exemap::propose::reading::read_build(functions, hashes, expected, images).map_err(|e| {
        eprintln!("error: {e}");
        ExitCode::from(1)
    })
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// A PC image read for its functions and data, with what its exports say.
struct PcScan {
    scan: mercs2_exemap::reachscan::Scan,
    /// The reviewed function tables of the image.
    declared: Vec<(u32, u32, String)>,
    starts: std::collections::BTreeSet<u32>,
    vtables: std::collections::BTreeSet<u32>,
    /// How many calls of a function the export knows from code that is not read: it belongs to no function, or lies in
    /// another block.
    callers_not_read: std::collections::HashMap<u32, usize>,
    started: std::time::Instant,
}

fn pc_scan(catalogue: &Catalogue, image_id: &str, image: &Path, functions: &Path, exports: &Path, object_cap: u32) -> Result<PcScan, ExitCode> {
    use std::collections::{BTreeMap, BTreeSet};
    let fail = |e: mercs2_exemap::Error| {
        eprintln!("error: {e}");
        ExitCode::from(1)
    };
    let text = std::fs::read_to_string(functions).map_err(|e| {
        eprintln!("error: cannot read {}: {e}", functions.display());
        ExitCode::from(2)
    })?;
    let header: serde_json::Value =
        serde_json::from_str(text.lines().next().unwrap_or("")).map_err(|e| fail(mercs2_exemap::Error::new(format!("{}: first line: {e}", functions.display()))))?;
    let bytes = read(image)?;
    let sha = mercs2_exemap::sha256_hex(&bytes);
    if header["program_sha256"].as_str() != Some(sha.as_str()) {
        return Err(fail(mercs2_exemap::Error::new(format!("{} has sha256 {sha}; {} is of {}", image.display(), functions.display(), header["program_sha256"]))));
    }
    let images = mercs2_exemap::images::Images::embedded(catalogue).map_err(fail)?;
    let img = images.image(image_id).ok_or_else(|| fail(mercs2_exemap::Error::new(format!("images.tsv has no image {image_id}"))))?;
    if img.platform != mercs2_exemap::images::Platform::Pc {
        return Err(fail(mercs2_exemap::Error::new(format!("this command reads little-endian x86 PC images; {image_id} is not one"))));
    }
    let pe = mercs2_exemap::image::Image::parse(&bytes).map_err(fail)?;
    let funcs = mercs2_exemap::reach::parse_functions(&text, &functions.display().to_string()).map_err(fail)?;
    let rtti = mercs2_exemap::matcher::Exports::load(exports, image_id, false).map_err(fail)?;
    // The program's own code is the block with most functions.
    let mut per_block: BTreeMap<&str, usize> = BTreeMap::new();
    for f in funcs.values() {
        *per_block.entry(f.block.as_str()).or_default() += 1;
    }
    let text_block = per_block.iter().max_by_key(|(_, n)| **n).map(|(b, _)| b.to_string()).unwrap_or_default();
    let entry = pe.pe.image_base + pe.pe.entry;
    let text_probe = funcs.values().find(|f| f.block == text_block).map_or(entry, |f| f.va);
    let starts: BTreeSet<u32> = funcs.keys().copied().collect();
    let text_funcs: Vec<u32> = funcs.values().filter(|f| f.block == text_block).map(|f| f.va).collect();
    let vtables: BTreeSet<u32> = rtti.vtables.iter().map(|v| v.vtable).collect();
    let boundaries: Vec<u32> = vtables.iter().flat_map(|v| [*v, v.wrapping_sub(4)]).collect();
    let read: std::collections::HashSet<u32> = text_funcs.iter().copied().collect();
    let callers_not_read = funcs
        .values()
        .map(|f| (f.va, f.nofunction_sites.len() + f.callers.iter().filter(|c| !read.contains(c)).count()))
        .filter(|(_, n)| *n > 0)
        .collect();
    let started = std::time::Instant::now();
    let mut scan = mercs2_exemap::reachscan::Scan::build(mercs2_exemap::reachscan::CodeMap::from_image(&pe), &starts, &text_funcs, &boundaries, object_cap, text_probe);
    let declared = mercs2_exemap::functiontables::for_image(&mercs2_exemap::functiontables::embedded().map_err(fail)?, image_id);
    scan.declare(&declared);
    Ok(PcScan { scan, declared, starts, vtables, callers_not_read, started })
}
