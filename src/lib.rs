//! BLFS (Beyond Linux From Scratch) dependency analyzer.
//!
//! Parses the BLFS DocBook XML sources, extracts the package dependency
//! relationships (required / recommended / optional, with `runtime` markers
//! and revision variants), and provides a dependency graph with tree
//! extraction and visualization (ASCII + Mermaid) output. It can also
//! generate build scripts (shell + JSON plan) from the book's installation
//! sections.

pub mod audit;
pub mod build;
pub mod entities;
pub mod graph;
pub mod models;
pub mod parser;
pub mod render;
pub mod runner;
pub mod validate;
pub mod viz;
