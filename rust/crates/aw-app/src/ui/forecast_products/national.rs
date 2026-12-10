//! National Products: the latest WPC, SPC, NHC and CPC AFOS text in tabs.
//! Port of `ui/dialogs/national_products_dialog.py`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use aw_providers::products::tabs::{
    is_product_in_season, load_national_tab, national_tabs_for_date, NATIONAL_TABS,
};
use aw_providers::products::{ForecastProductService, ProductResult};
use chrono::Utc;
use wxdragon::prelude::*;

use super::panel::{PanelOptions, ProductPanel};
use super::{post_to_ui, Texts, WidgetSpec};

const TITLE: &str = "National Products";

pub(super) const WIDGETS: WidgetSpec = &[("Button#CLOSE", "&Close")];

fn add_national_tab(
    notebook: &Notebook,
    service: &Arc<ForecastProductService>,
    product_id: &'static str,
    label: &'static str,
    autoload: bool,
) -> Rc<ProductPanel> {
    let service = service.clone();
    let panel = ProductPanel::new(
        notebook,
        PanelOptions {
            product_type: product_id.to_string(),
            loader: Arc::new(move || {
                load_national_tab(&service, product_id).map(|p| ProductResult::One(Some(p)))
            }),
            cwa_office: Some("IEM".into()),
            location_name: "National".into(),
            on_availability: None,
            advanced_lookup: None,
            autoload,
        },
    );
    notebook.add_page(&panel.panel, label, false, None);
    panel
}

fn populate_notebook(
    notebook: &Notebook,
    service: &Arc<ForecastProductService>,
    show_all: bool,
) -> Vec<Rc<ProductPanel>> {
    national_tabs_for_date(Utc::now(), show_all)
        .into_iter()
        .enumerate()
        .map(|(index, (product_id, label))| {
            add_national_tab(notebook, service, product_id, label, index == 0)
        })
        .collect()
}

/// `show_national_products_dialog`: modal, destroyed on close.
pub(crate) fn show_national_products_dialog(
    parent: &dyn WxWidget,
    service: Arc<ForecastProductService>,
) {
    let dialog = Dialog::builder(parent, TITLE)
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .build();
    let mut texts = Texts::new(WIDGETS);
    let main_sizer = BoxSizer::builder(Orientation::Vertical).build();
    let notebook = Notebook::builder(&dialog).build();

    let panels: Rc<RefCell<Vec<Rc<ProductPanel>>>> =
        Rc::new(RefCell::new(populate_notebook(&notebook, &service, false)));
    main_sizer.add(&notebook, 1, SizerFlag::All | SizerFlag::Expand, 8);

    let button_sizer = BoxSizer::builder(Orientation::Horizontal).build();
    let show_all_checkbox = CheckBox::builder(&dialog)
        .with_label("Show &off-season discussions")
        .build();
    let close_button = Button::builder(&dialog)
        .with_id(ID_CLOSE)
        .with_label(texts.next("Button#CLOSE"))
        .build();
    button_sizer.add(&show_all_checkbox, 0, SizerFlag::AlignCenterVertical, 0);
    button_sizer.add_stretch_spacer(1);
    button_sizer.add(&close_button, 0, SizerFlag::empty(), 0);
    main_sizer.add_sizer(&button_sizer, 0, SizerFlag::All | SizerFlag::Expand, 8);
    dialog.set_sizer(main_sizer, true);

    close_button.on_click(move |e| {
        e.event.skip(false);
        dialog.end_modal(ID_CLOSE);
    });
    {
        let panels = panels.clone();
        let service = service.clone();
        show_all_checkbox.on_toggled(move |_| {
            let show_all = show_all_checkbox.is_checked();
            if show_all {
                let existing: Vec<String> = panels
                    .borrow()
                    .iter()
                    .map(|p| p.product_type().to_string())
                    .collect();
                let mut added = Vec::new();
                for (product_id, label) in NATIONAL_TABS {
                    if !existing.iter().any(|id| id == product_id) {
                        added.push(add_national_tab(
                            &notebook, &service, product_id, label, false,
                        ));
                    }
                }
                panels.borrow_mut().extend(added);
            } else {
                let now = Utc::now();
                let selected_id = usize::try_from(notebook.selection())
                    .ok()
                    .and_then(|i| panels.borrow().get(i).map(|p| p.product_type().to_string()));
                let remove_indices: Vec<usize> = panels
                    .borrow()
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| !is_product_in_season(&p.product_type(), now))
                    .map(|(i, _)| i)
                    .collect();
                let mut removed = Vec::with_capacity(remove_indices.len());
                for index in remove_indices.into_iter().rev() {
                    let panel = panels.borrow_mut().remove(index);
                    notebook.remove_page(index);
                    removed.push(panel);
                }
                for panel in removed {
                    panel.close();
                    panel.panel.destroy();
                }
                let restored_index = selected_id
                    .and_then(|id| panels.borrow().iter().position(|p| p.product_type() == id));
                if let Some(index) = restored_index {
                    notebook.set_selection(index);
                }
                let active_panel = usize::try_from(notebook.selection())
                    .ok()
                    .and_then(|i| panels.borrow().get(i).cloned());
                if let Some(panel) = active_panel {
                    panel.ensure_loaded();
                }
            }
        });
    }
    {
        let panels = panels.clone();
        notebook.on_page_changed(move |_| {
            let selected = usize::try_from(notebook.selection()).ok();
            let borrowed = panels.borrow();
            if let Some(panel) = selected.and_then(|i| borrowed.get(i)) {
                panel.ensure_loaded();
            }
        });
    }
    dialog.bind_internal(EventType::CHAR_HOOK, move |e: Event| {
        if e.get_key_code() == Some(WXK_ESCAPE) {
            e.skip(false);
            dialog.close(false);
        } else {
            e.skip(true);
        }
    });

    dialog.set_size(Size::new(760, 620));
    dialog.centre();
    post_to_ui(move || notebook.set_focus());
    dialog.show_modal();
    for panel in panels.borrow().iter() {
        panel.close();
    }
    dialog.destroy();
}
