use uuid::Uuid;

use crate::{
    domain::{
        category::{
            Category, CategoryKind, CreateCategoryRequest, ListCategoriesQuery,
            UpdateCategoryRequest,
        },
        common::WorkspaceAuthCtx,
    },
    modules::category::{
        ports::{CategoryStore, NewCategoryRecord, UpdateCategoryPatch},
        usecase::CategoryUsecase,
    },
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: CategoryStore> CategoryUsecase<R> {
    async fn validate_parent_category(
        &self,
        workspace_id: Uuid,
        self_id: Option<Uuid>,
        parent_id: Uuid,
        expected_kind: CategoryKind,
    ) -> AppResult<()> {
        if self_id == Some(parent_id) {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Kategori tidak dapat menjadi induk bagi dirinya sendiri",
            ));
        }
        let parent = self
            .repo
            .find_category_by_id(workspace_id, parent_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Kategori induk tidak ditemukan")
            })?;

        if parent.kind != expected_kind {
            return Err(AppError::bad_request(
                ErrorReason::CategoryKindMismatch,
                "Kategori induk harus memiliki jenis (INCOME/EXPENSE) yang sama",
            ));
        }
        if parent.parent_id.is_some() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Hierarki kategori maksimal 2 tingkat (sub-kategori tidak dapat memiliki anak)",
            ));
        }
        if parent.is_uncategorized_bucket {
            return Err(AppError::bad_request(
                ErrorReason::ProtectedSystemCategory,
                "Kategori sistem 'Belum Dikategorikan' tidak dapat dijadikan kategori induk",
            ));
        }
        Ok(())
    }

    pub async fn create_category(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateCategoryRequest,
    ) -> AppResult<Category> {
        // 1. Enforce writer role (OWNER or EDITOR)
        Self::require_writer(ctx)?;

        // 2. Enforce 50/30/20 kind-vs-budgetGroup invariant & optional hex color format
        Self::validate_kind_and_budget_group(req.kind, req.budget_group)?;
        let color_hex = Self::trim_optional(req.color_hex);
        Self::validate_optional_color(color_hex.as_deref())?;

        // 3. Verify optional parent category belongs to same workspace, same kind, and top-level
        if let Some(parent_id) = req.parent_id {
            self.validate_parent_category(ctx.workspace_id, None, parent_id, req.kind)
                .await?;
        }

        // 4. Persist new category scoped to ctx.workspace_id
        let record = NewCategoryRecord {
            id: Uuid::now_v7(),
            workspace_id: ctx.workspace_id,
            parent_id: req.parent_id,
            name: req.name.trim().to_string(),
            kind: req.kind,
            budget_group: req.budget_group,
            icon_slug: Self::trim_optional(req.icon_slug),
            color_hex,
            sort_order: req.sort_order.unwrap_or(50),
        };
        self.repo.create_category(record).await
    }

    pub async fn list_categories(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListCategoriesQuery,
    ) -> AppResult<Vec<Category>> {
        // 1. Fetch categories strictly scoped to ctx.workspace_id
        self.repo
            .list_categories(
                ctx.workspace_id,
                query.kind,
                query.include_archived.unwrap_or(false),
            )
            .await
    }

    pub async fn get_category(
        &self,
        ctx: &WorkspaceAuthCtx,
        category_id: Uuid,
    ) -> AppResult<Category> {
        // 1. Fetch active category strictly scoped to ctx.workspace_id (Anti-IDOR)
        self.repo
            .find_category_by_id(ctx.workspace_id, category_id)
            .await?
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Kategori tidak ditemukan"))
    }

    pub async fn update_category(
        &self,
        ctx: &WorkspaceAuthCtx,
        category_id: Uuid,
        req: UpdateCategoryRequest,
    ) -> AppResult<Category> {
        // 1. Enforce writer role and load existing active category
        Self::require_writer(ctx)?;
        let existing = self.get_category(ctx, category_id).await?;

        // 2. Reject empty no-op updates
        let has_change = req.parent_id.is_some()
            || req.name.is_some()
            || req.budget_group.is_some()
            || req.icon_slug.is_some()
            || req.color_hex.is_some()
            || req.sort_order.is_some();
        if !has_change {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Minimal satu field perubahan kategori harus diisi",
            ));
        }

        // 3. Enforce 50/30/20 kind-vs-budgetGroup invariant & optional hex color format
        if req.budget_group.is_some() {
            Self::validate_kind_and_budget_group(existing.kind, req.budget_group)?;
        }
        let color_patch = req.color_hex.map(|v| Self::trim_optional(Some(v)));
        if let Some(ref inner) = color_patch {
            Self::validate_optional_color(inner.as_deref())?;
        }
        if let Some(parent_id) = req.parent_id {
            self.validate_parent_category(
                ctx.workspace_id,
                Some(category_id),
                parent_id,
                existing.kind,
            )
            .await?;
        }

        // 4. Persist validated category patch
        let patch = UpdateCategoryPatch {
            parent_id: req.parent_id,
            name: req.name.map(|n| n.trim().to_string()),
            budget_group: req.budget_group,
            icon_slug: req.icon_slug.map(|v| Self::trim_optional(Some(v))),
            color_hex: color_patch,
            sort_order: req.sort_order,
        };
        self.repo
            .update_category(ctx.workspace_id, category_id, patch)
            .await
    }

    pub async fn archive_category(
        &self,
        ctx: &WorkspaceAuthCtx,
        category_id: Uuid,
    ) -> AppResult<()> {
        // 1. Enforce writer role and load category inside ctx.workspace_id
        Self::require_writer(ctx)?;
        let existing = self.get_category(ctx, category_id).await?;

        // 2. Strictly protect the system Uncategorized inbox bucket from deletion/archiving
        if existing.is_uncategorized_bucket {
            return Err(AppError::forbidden(
                ErrorReason::ProtectedSystemCategory,
                "Kategori sistem 'Belum Dikategorikan' dilindungi dan tidak dapat dihapus",
            ));
        }

        // 3. Refuse archiving a parent category that still has active sub-categories
        let child_count = self
            .repo
            .count_active_subcategories(ctx.workspace_id, category_id)
            .await?;
        if child_count > 0 {
            return Err(AppError::conflict(
                ErrorReason::Conflict,
                "Arsipkan terlebih dahulu seluruh sub-kategori di bawah kategori induk ini",
            ));
        }

        // 4. Soft-archive category in PostgreSQL
        self.repo
            .archive_category(ctx.workspace_id, category_id)
            .await
    }
}
