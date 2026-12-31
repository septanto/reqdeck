mod env;
mod http;
mod script;

use self::{
    env::render_env_file,
    http::render_request_block,
    script::{render_script_stub, sanitize_request_id},
};
use super::{
    PlannedFileKind, PostmanCollection, PostmanEnvironment, PostmanImportOptions,
    PostmanImportPlan, PostmanPlannedFile,
    parse::{PostmanAuth, PostmanEvent, PostmanFolder, PostmanItem, PostmanRequestItem},
};
use crate::{
    importer::{collapse_whitespace, deduplicate_slug, slugify, validate_target_paths},
    script::discover::sidecar_path,
};
use anyhow::Result;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

struct PlanBuilder<'a> {
    collection: &'a PostmanCollection,
    options: &'a PostmanImportOptions,
    files: Vec<PostmanPlannedFile>,
    warnings: Vec<String>,
    total_requests: usize,
}

#[derive(Clone)]
struct FolderContext<'a> {
    folder_trail: Vec<&'a str>,
    auth: Option<&'a PostmanAuth>,
    events: Vec<(&'a str, &'a PostmanEvent)>,
}

pub fn plan_import(
    collection: &PostmanCollection,
    environment: Option<&PostmanEnvironment>,
    options: &PostmanImportOptions,
) -> Result<PostmanImportPlan> {
    validate_target_paths(
        &options.target_folder,
        options.generate_env,
        &options.env_path,
    )?;

    let mut builder = PlanBuilder {
        collection,
        options,
        files: Vec::new(),
        warnings: collection.warnings.clone(),
        total_requests: 0,
    };

    let root_events: Vec<(&str, &PostmanEvent)> = collection
        .events
        .iter()
        .map(|ev| (collection.name.as_str(), ev))
        .collect();
    let root_ctx = FolderContext {
        folder_trail: Vec::new(),
        auth: collection.auth.as_ref(),
        events: root_events,
    };

    builder.visit_items(&collection.items, Path::new(""), &root_ctx, true);

    if options.generate_env {
        let env_contents = render_env_file(
            collection,
            environment,
            &options.env_path,
            options.blank_secrets,
            &mut builder.warnings,
        );
        builder.files.push(PostmanPlannedFile {
            path: options.env_path.clone(),
            relative_path: PathBuf::new(),
            contents: env_contents,
            request_count: 0,
            kind: PlannedFileKind::Env,
        });
    }

    Ok(PostmanImportPlan {
        title: collection.name.clone(),
        environment_name: environment.map(|e| e.name.clone()),
        request_count: builder.total_requests,
        files: builder.files,
        warnings: builder.warnings,
    })
}

impl<'a> PlanBuilder<'a> {
    fn visit_items(
        &mut self,
        items: &'a [PostmanItem],
        rel_dir: &Path,
        ctx: &FolderContext<'a>,
        is_root: bool,
    ) {
        let mut direct_requests: Vec<&'a PostmanRequestItem> = Vec::new();
        let mut non_empty_folders: Vec<&'a PostmanFolder> = Vec::new();

        for item in items {
            match item {
                PostmanItem::Request(req) => direct_requests.push(req.as_ref()),
                PostmanItem::Folder(folder) => {
                    if folder_has_requests(folder) {
                        non_empty_folders.push(folder);
                    } else {
                        self.warnings.push(format!(
                            "Skipped empty folder '{}'",
                            collapse_whitespace(&folder.name)
                        ));
                    }
                }
            }
        }

        let mut used_slugs: HashSet<String> = HashSet::new();

        if !direct_requests.is_empty() {
            let preferred = if is_root && non_empty_folders.is_empty() {
                self.collection.default_slug.as_str()
            } else {
                "requests"
            };
            let slug = deduplicate_slug(preferred, &mut used_slugs);
            let rel_http = rel_dir.join(format!("{slug}.http"));
            self.emit_http_group(&rel_http, &direct_requests, ctx);
        }

        for folder in non_empty_folders {
            let base_slug = slugify(&folder.name, "folder");
            let slug = deduplicate_slug(&base_slug, &mut used_slugs);

            let mut child_ctx = ctx.clone();
            child_ctx.folder_trail.push(folder.name.as_str());
            if let Some(auth) = folder.auth.as_ref() {
                child_ctx.auth = Some(auth);
            }
            for ev in &folder.events {
                child_ctx.events.push((folder.name.as_str(), ev));
            }

            if folder_has_non_empty_subfolders(folder) {
                let child_dir = rel_dir.join(&slug);
                self.visit_items(&folder.items, &child_dir, &child_ctx, false);
            } else {
                let requests: Vec<&'a PostmanRequestItem> = folder
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        PostmanItem::Request(req) => Some(req.as_ref()),
                        PostmanItem::Folder(empty) => {
                            self.warnings.push(format!(
                                "Skipped empty folder '{}'",
                                collapse_whitespace(&empty.name)
                            ));
                            None
                        }
                    })
                    .collect();
                if !requests.is_empty() {
                    let rel_http = rel_dir.join(format!("{slug}.http"));
                    self.emit_http_group(&rel_http, &requests, &child_ctx);
                }
            }
        }
    }

    fn emit_http_group(
        &mut self,
        rel_http: &Path,
        requests: &[&'a PostmanRequestItem],
        ctx: &FolderContext<'a>,
    ) {
        let has_any_scripts =
            !ctx.events.is_empty() || requests.iter().any(|r| !r.events.is_empty());
        let emit_script = self.options.generate_scripts && has_any_scripts;

        let mut file_vars: Vec<(String, String)> = Vec::new();
        let mut seen_vars: HashSet<String> = HashSet::new();
        let mut used_req_ids: HashSet<String> = HashSet::new();
        let mut request_scripts: Vec<(String, &str, &[PostmanEvent])> = Vec::new();
        let mut blocks: Vec<String> = Vec::with_capacity(requests.len());

        let mut declare_var = |name: String, value: String| {
            if seen_vars.insert(name.clone()) {
                file_vars.push((name, value));
            }
        };

        for req_item in requests {
            let req_id = if emit_script && !req_item.events.is_empty() {
                let base = sanitize_request_id(&req_item.name);
                let id = deduplicate_slug(&base, &mut used_req_ids);
                request_scripts.push((id.clone(), req_item.name.as_str(), &req_item.events));
                Some(id)
            } else {
                None
            };

            let block = render_request_block(
                req_item,
                req_id.as_deref(),
                ctx.auth,
                self.options.blank_secrets,
                &mut declare_var,
                &mut self.warnings,
            );
            blocks.push(block);
        }

        let mut http_out = String::new();
        let title = collapse_whitespace(&self.collection.name);
        if ctx.folder_trail.is_empty() {
            http_out.push_str(&format!("# Imported from Postman collection: {title}\n"));
        } else {
            let trail = ctx
                .folder_trail
                .iter()
                .map(|s| collapse_whitespace(s))
                .collect::<Vec<_>>()
                .join(" / ");
            http_out.push_str(&format!(
                "# Imported from Postman collection: {title} — {trail}\n"
            ));
        }

        if !file_vars.is_empty() {
            http_out.push('\n');
            for (name, value) in &file_vars {
                let safe = collapse_whitespace(value);
                http_out.push_str(&format!("@{name} = {safe}\n"));
            }
        }

        for block in blocks {
            http_out.push('\n');
            http_out.push_str(&block);
        }

        let full_http = self.options.target_folder.join(rel_http);
        let request_count = requests.len();
        self.total_requests += request_count;
        self.files.push(PostmanPlannedFile {
            path: full_http.clone(),
            relative_path: rel_http.to_path_buf(),
            contents: http_out,
            request_count,
            kind: PlannedFileKind::Http,
        });

        if emit_script {
            let rel_js = sidecar_path(rel_http);
            let full_js = self.options.target_folder.join(&rel_js);
            let js_contents = render_script_stub(
                &self.collection.name,
                rel_http,
                &ctx.events,
                &request_scripts,
            );
            self.files.push(PostmanPlannedFile {
                path: full_js,
                relative_path: rel_js,
                contents: js_contents,
                request_count: 0,
                kind: PlannedFileKind::Script,
            });
        }
    }
}

fn folder_has_requests(folder: &PostmanFolder) -> bool {
    folder.items.iter().any(|item| match item {
        PostmanItem::Request(_) => true,
        PostmanItem::Folder(child) => folder_has_requests(child),
    })
}

fn folder_has_non_empty_subfolders(folder: &PostmanFolder) -> bool {
    folder.items.iter().any(|item| match item {
        PostmanItem::Folder(child) => folder_has_requests(child),
        PostmanItem::Request(_) => false,
    })
}
