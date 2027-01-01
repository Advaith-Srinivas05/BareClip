//! The Transitions panel, and the Filters, Effects, Adjust colours and Fade controls for a selected
//! clip.

use std::sync::mpsc::{Receiver, channel};

use bareclip_core::{
    effects::{
        ADJUST_RANGE, ClipLook, FILTER_INTENSITY_START, FILTER_INTENSITY_TOP, FILTERS, Filter,
        LONGEST_TRANSITION_SECONDS, SHORTEST_TRANSITION_SECONDS, TRANSITION_GROUPS, Transition,
        TransitionKind,
    },
    picture_effects::{Control, EFFECTS, EffectKind, Effects, SLIDER_TOP},
    timeline::Clip,
};
use bareclip_media::DecodedPicture;
use bareclip_render::LayerPicture;

use super::*;
use crate::{layers::CardDrawer, timeline::TransitionDrag};

const CARD_COLUMNS: usize = 2;
const CARD_GAP: f32 = 8.0;
pub(super) const LOOK_PANEL_WIDTH: f32 = 250.0;
/// How long the pointer rests on a card before it starts moving, the same as a title's.
const CARD_HOVER_SECONDS: f64 = 1.0;
/// How long a transition card takes to play, and the pause before it plays again.
const CARD_PLAY_SECONDS: f32 = 1.2;
const CARD_PAUSE_SECONDS: f32 = 0.5;
/// How many cards get a picture each frame, so opening a panel stays smooth.
const CARDS_DRAWN_PER_FRAME: usize = 3;
/// A card's picture, and how much of the card's width its height is.
const CARD_SHAPE: f32 = 0.625;
/// The room under a card's picture for its name, which takes up to two lines.
const CARD_NAME_HEIGHT: f32 = 36.0;
/// The sliders reach this far, and a longer fade can be typed in.
const LONGEST_FADE_SLIDER_SECONDS: f64 = 2.0;
/// How long an effect's card plays before it starts again.
const EFFECT_CARD_SECONDS: f64 = 5.0;
/// How long the clip an effect's card shows is taken to be, the same as a sample recording.
const EFFECT_CARD_LENGTH: f32 = 5.0;
/// The right-hand rail's tools: its tab, the panel's heading, the tab's name and its symbol.
const LOOK_TABS: [(LookTab, &str, &str, icons::Icon); 9] = [
    (LookTab::Text, "Text", "Text", icons::TYPE),
    (LookTab::Shape, "Shape", "Shape", icons::SHAPES),
    (LookTab::Animate, "Animate", "Animate", icons::WAND_SPARKLES),
    (LookTab::Filters, "Filters", "Filters", icons::APERTURE),
    (LookTab::Effects, "Effects", "Effects", icons::SPARKLES),
    (
        LookTab::Colours,
        "Adjust colours",
        "Colours",
        icons::SWATCH_BOOK,
    ),
    (LookTab::Fade, "Fade", "Fade", icons::CONTRAST),
    (LookTab::Speed, "Speed", "Speed", icons::GAUGE),
    (LookTab::Audio, "Audio", "Audio", icons::VOLUME_2),
];
/// The 3x3 grid's spots, across and then down.
const GRID_NAMES: [&str; 9] = [
    "Top left",
    "Top",
    "Top right",
    "Left",
    "Middle",
    "Right",
    "Bottom left",
    "Bottom",
    "Bottom right",
];

/// A transition card the pointer is resting on.
#[derive(Clone, Copy, Debug)]
pub(super) struct TransitionHover {
    kind: TransitionKind,
    since: f64,
    seen: bool,
}

/// An effect card the pointer is resting on.
#[derive(Clone, Copy, Debug)]
pub(super) struct EffectHover {
    kind: EffectKind,
    since: f64,
    seen: bool,
}

/// What was pressed on an effect's card.
enum CardPress {
    Nothing,
    Card,
    Settings,
}

/// A card's name under its picture, going onto a second line rather than past the card's edge,
/// and cut short with an ellipsis after that.
fn card_name(painter: &egui::Painter, picture: egui::Rect, name: &str, colour: Color32) {
    let mut job = egui::text::LayoutJob::simple(
        name.to_owned(),
        egui::FontId::proportional(12.0),
        colour,
        picture.width() - 4.0,
    );
    job.wrap.max_rows = 2;
    job.wrap.overflow_character = Some('…');
    let words = painter.layout_job(job);
    painter.galley(
        pos2(picture.left() + 2.0, picture.bottom() + 3.0),
        words,
        colour,
    );
}

fn press_of(card: bool, settings: bool) -> CardPress {
    if settings {
        CardPress::Settings
    } else if card {
        CardPress::Card
    } else {
        CardPress::Nothing
    }
}

/// When an effect's card is shown at rest, in seconds into a 5 second clip. Most show a moment
/// where the effect is plain to see, and Flash is black.
fn card_moment(kind: EffectKind) -> f32 {
    match kind {
        EffectKind::Flash => 0.5,
        EffectKind::Spin => 1.5,
        EffectKind::Smoke => 2.5,
        _ => 1.0,
    }
}

/// A card's look with one effect on, at its starting settings, `seconds` into the card's clip.
fn effect_card_look(kind: EffectKind, seconds: f32) -> bareclip_render::PictureLook {
    let mut effects = Effects::default();
    effects.set(kind, true);
    let mut look = bareclip_render::PictureLook::PLAIN;
    look.effects = effects.at(
        Ticks::from_seconds(f64::from(seconds)),
        Ticks::from_seconds(f64::from(EFFECT_CARD_LENGTH)),
        0,
    );
    look
}

/// The picture filter cards show, read from the selected clip off to one side.
pub(super) struct FilterSource {
    media: MediaId,
    coming: Option<Receiver<Option<DecodedPicture>>>,
    picture: Option<DecodedPicture>,
    /// Whether it has been asked for already and an image has no need of it.
    still: Option<Arc<StillPicture>>,
}

/// The pictures that the panels have made.
#[derive(Default)]
pub(super) struct LookPictures {
    pub(super) drawer: Option<CardDrawer>,
    drawer_failed: bool,
    transitions: HashMap<TransitionKind, TextureHandle>,
    filters: HashMap<(MediaId, Filter), TextureHandle>,
    effects: HashMap<(MediaId, EffectKind), TextureHandle>,
    source: Option<FilterSource>,
    hover: Option<TransitionHover>,
    effect_hover: Option<EffectHover>,
}

impl Editor {
    /// Opens the panel where a transition is changed, and selects it.
    pub(super) fn select_join(&mut self, id: ClipId) {
        self.selected_join = Some(id);
        self.selected = None;
        self.selected_gap = None;
        self.left_panel = LeftPanel::Transitions;
        self.media_panel_open = true;
    }

    /// Forgets the selected transition if it has gone, such as after an undo.
    pub(super) fn settle_selected_join(&mut self) {
        if let Some(id) = self.selected_join
            && self
                .project
                .tracks
                .clip(id)
                .is_none_or(|clip| clip.transition.is_none())
        {
            self.selected_join = None;
        }
    }

    pub(super) fn delete_selected_join(&mut self) -> bool {
        let Some(id) = self.selected_join.take() else {
            return false;
        };
        self.record();
        self.project.tracks.set_transition(id, None);
        true
    }

    /// Puts a new transition at a join, or swaps the one that is there, keeping how long it lasts.
    pub(super) fn add_transition(&mut self, id: ClipId, kind: TransitionKind) {
        let old = self
            .project
            .tracks
            .clip(id)
            .and_then(|clip| clip.transition);
        let new = old.map_or_else(|| Transition::new(kind), |old| Transition { kind, ..old });
        self.record();
        self.project.tracks.set_transition(id, Some(new));
        self.select_join(id);
    }

    /// One hold of a control is one undo step, in the same way as a title's.
    fn before_change(&mut self) {
        if self.title_before.is_none() {
            self.title_before = Some(self.project.clone());
        }
    }

    fn change_look(&mut self, id: ClipId, change: impl Fn(&mut ClipLook)) {
        let Some(clip) = self.project.tracks.clip(id) else {
            return;
        };
        let mut look = clip.look;
        change(&mut look);
        if look != clip.look {
            self.before_change();
            self.project.tracks.set_look(id, look);
        }
    }

    fn change_transition_length(&mut self, id: ClipId, seconds: f64) {
        let Some(transition) = self
            .project
            .tracks
            .clip(id)
            .and_then(|clip| clip.transition)
        else {
            return;
        };
        let duration = Ticks::from_seconds(seconds).0;
        if duration != transition.duration {
            self.before_change();
            self.project.tracks.set_transition(
                id,
                Some(Transition {
                    duration,
                    ..transition
                }),
            );
        }
    }

    /// Gets ready what draws the cards, on the window's GPU. Without one the cards go without.
    fn card_drawer(&mut self) -> Option<&mut CardDrawer> {
        if self.look_pictures.drawer.is_none() && !self.look_pictures.drawer_failed {
            let made = self.layer_display.as_ref().map(CardDrawer::new);
            match made {
                Some(Ok(drawer)) => self.look_pictures.drawer = Some(drawer),
                Some(Err(_)) => self.look_pictures.drawer_failed = true,
                None => {}
            }
        }
        self.look_pictures.drawer.as_mut()
    }

    /// The Transitions panel. The search box filters it, and the selected transition's length and a
    /// None card sit at the top, because there is no second panel for those.
    pub(super) fn transitions_panel(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.transition_search)
                .hint_text("Search transitions")
                .desired_width(f32::INFINITY),
        );
        search.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Search transitions")
        });
        ui.add_space(8.0);
        let selected = self.selected_join.and_then(|id| {
            let transition = self.project.tracks.clip(id)?.transition?;
            Some((id, transition))
        });
        if let Some(hover) = &mut self.look_pictures.hover {
            hover.seen = false;
        }
        let wanted = self.transition_search.trim().to_lowercase();
        let mut left_to_draw = CARDS_DRAWN_PER_FRAME;
        let mut picked = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                let card = (width - CARD_GAP) / CARD_COLUMNS as f32;
                match selected {
                    Some((id, transition)) => {
                        self.transition_length(ui, palette, id, transition);
                        ui.add_space(8.0);
                        if ui
                            .add(
                                ActionButton::new(palette, Kind::Secondary, "None")
                                    .icon(icons::X)
                                    .width(width),
                            )
                            .on_hover_text("Take this transition away")
                            .clicked()
                        {
                            self.delete_selected_join();
                        }
                        ui.add_space(10.0);
                    }
                    None => {
                        ui.colored_label(
                            palette.text_muted,
                            RichText::new("Drag a transition between two clips on the timeline.")
                                .size(12.0),
                        );
                        ui.add_space(10.0);
                    }
                }
                let chosen = selected.map(|(_, transition)| transition.kind);
                for (heading, kinds) in TRANSITION_GROUPS {
                    let matching: Vec<TransitionKind> = kinds
                        .iter()
                        .copied()
                        .filter(|kind| kind.name().to_lowercase().contains(&wanted))
                        .collect();
                    if matching.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(heading).font(fonts::strong(13.0)));
                    ui.add_space(6.0);
                    for row in matching.chunks(CARD_COLUMNS) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = CARD_GAP;
                            for kind in row {
                                let is_chosen = chosen == Some(*kind);
                                if self.transition_card(
                                    ui,
                                    palette,
                                    *kind,
                                    card,
                                    is_chosen,
                                    &mut left_to_draw,
                                ) {
                                    picked = Some(*kind);
                                }
                            }
                        });
                        ui.add_space(CARD_GAP);
                    }
                    ui.add_space(6.0);
                }
            });
        if self.look_pictures.hover.is_some_and(|hover| !hover.seen) {
            self.look_pictures.hover = None;
        }
        if left_to_draw == 0 {
            ui.ctx().request_repaint();
        }
        if let (Some(kind), Some((id, _))) = (picked, selected) {
            self.add_transition(id, kind);
        }
    }

    fn transition_length(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        id: ClipId,
        transition: Transition,
    ) {
        ui.label(RichText::new("Duration").font(fonts::strong(13.0)));
        ui.add_space(4.0);
        let longest = self
            .project
            .tracks
            .longest_join(id)
            .map_or(LONGEST_TRANSITION_SECONDS, Ticks::as_seconds)
            .clamp(SHORTEST_TRANSITION_SECONDS, LONGEST_TRANSITION_SECONDS);
        let mut seconds = Ticks(transition.duration).as_seconds();
        ui.horizontal(|ui| {
            let number_width = 62.0;
            let room = ui.available_width() - number_width - ui.spacing().item_spacing.x;
            set_slider_look(ui, palette);
            ui.spacing_mut().slider_width = room;
            let slider = ui.add(
                egui::Slider::new(&mut seconds, SHORTEST_TRANSITION_SECONDS..=longest)
                    .show_value(false)
                    .trailing_fill(true),
            );
            slider.widget_info(|| {
                egui::WidgetInfo::slider(slider.enabled(), seconds, "Transition duration")
            });
            if slider.drag_stopped() || slider.clicked() {
                slider.surrender_focus();
            }
            ui.add_sized(
                vec2(number_width, 22.0),
                egui::DragValue::new(&mut seconds)
                    .speed(0.01)
                    .range(SHORTEST_TRANSITION_SECONDS..=longest)
                    .max_decimals(2)
                    .suffix(" s"),
            );
        });
        self.change_transition_length(id, seconds);
    }

    /// A transition to drag to the timeline. With one selected, pressing it swaps to this one.
    fn transition_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        kind: TransitionKind,
        width: f32,
        chosen: bool,
        left_to_draw: &mut usize,
    ) -> bool {
        let picture_height = width * CARD_SHAPE;
        let (whole, response) = ui.allocate_exact_size(
            vec2(width, picture_height + CARD_NAME_HEIGHT),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Add {}", kind.name()))
        });
        if response.drag_started() {
            response.dnd_set_drag_payload(TransitionDrag(kind));
        }
        if !ui.is_rect_visible(whole) {
            return response.clicked();
        }
        let picture = egui::Rect::from_min_size(whole.min, vec2(width, picture_height));
        let painter = ui.painter_at(whole);
        painter.rect_filled(picture, 6.0, palette.raised);
        let full = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

        let live = if response.hovered() {
            self.live_card(ui.ctx(), kind)
        } else {
            None
        };
        if let Some(live) = live {
            painter.image(live, picture, full, Color32::WHITE);
        } else {
            if !self.look_pictures.transitions.contains_key(&kind)
                && *left_to_draw > 0
                && let Some(drawn) = self
                    .card_drawer()
                    .and_then(|drawer| drawer.transition(kind))
            {
                *left_to_draw -= 1;
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [drawn.width as usize, drawn.height as usize],
                    &drawn.rgba,
                );
                let texture = ui.ctx().load_texture(
                    format!("transition-{kind:?}"),
                    image,
                    TextureOptions::LINEAR,
                );
                self.look_pictures.transitions.insert(kind, texture);
            }
            if let Some(texture) = self.look_pictures.transitions.get(&kind) {
                painter.image(texture.id(), picture, full, Color32::WHITE);
            }
        }
        let outline = if chosen {
            Some(palette.accent)
        } else if response.hovered() {
            Some(palette.text_muted)
        } else {
            None
        };
        if let Some(colour) = outline {
            painter.rect_stroke(
                picture,
                6.0,
                Stroke::new(2.0, colour),
                egui::StrokeKind::Inside,
            );
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            response
                .clone()
                .on_hover_text(format!("{}: drag between two clips", kind.name()));
        }
        card_name(&painter, picture, kind.name(), palette.text_muted);
        response.clicked()
    }

    /// Plays a card once the pointer has rested on it, on the GPU, and asks for the next frame.
    fn live_card(&mut self, ctx: &egui::Context, kind: TransitionKind) -> Option<egui::TextureId> {
        let now = ctx.input(|input| input.time);
        let hover = &mut self.look_pictures.hover;
        match hover {
            Some(hover) if hover.kind == kind => hover.seen = true,
            _ => {
                *hover = Some(TransitionHover {
                    kind,
                    since: now,
                    seen: true,
                });
            }
        }
        let since = hover.map_or(now, |hover| hover.since);
        let waited = now - since;
        if waited < CARD_HOVER_SECONDS {
            ctx.request_repaint_after(Duration::from_secs_f64(CARD_HOVER_SECONDS - waited));
            return None;
        }
        ctx.request_repaint();
        let looped =
            (waited - CARD_HOVER_SECONDS) as f32 % (CARD_PLAY_SECONDS + CARD_PAUSE_SECONDS);
        let progress = (looped / CARD_PLAY_SECONDS).min(1.0);
        self.card_drawer()?.live_transition(kind, progress)
    }

    /// The tools the selected clip has on the right-hand rail. A title has its own panel instead.
    pub(super) fn clip_tabs(&self) -> Vec<LookTab> {
        // A clip's tools change one clip, so they wait while several are selected.
        if !self.also_selected.is_empty() {
            return Vec::new();
        }
        let tracks = &self.project.tracks;
        let Some(clip) = self.selected.and_then(|id| tracks.clip(id)) else {
            return Vec::new();
        };
        if let Some(art) = self.art_of(clip) {
            use bareclip_core::art::ArtKind;
            return match art.kind() {
                ArtKind::Shape => vec![
                    LookTab::Shape,
                    LookTab::Animate,
                    LookTab::Effects,
                    LookTab::Colours,
                ],
                ArtKind::Annotation | ArtKind::Frame => vec![
                    LookTab::Fade,
                    LookTab::Filters,
                    LookTab::Effects,
                    LookTab::Colours,
                ],
                ArtKind::Overlay => vec![LookTab::Fade, LookTab::Effects, LookTab::Colours],
                ArtKind::Background => vec![
                    LookTab::Shape,
                    LookTab::Fade,
                    LookTab::Filters,
                    LookTab::Effects,
                    LookTab::Colours,
                ],
            };
        }
        if clip.is_title() {
            return vec![LookTab::Text, LookTab::Colours, LookTab::Fade];
        }
        let on_pictures = tracks
            .track_of(clip.id)
            .is_some_and(|row| row < tracks.picture_tracks().len());
        let mut tabs = Vec::new();
        if on_pictures {
            tabs.extend([
                LookTab::Filters,
                LookTab::Effects,
                LookTab::Colours,
                LookTab::Fade,
            ]);
        }
        if !clip.is_still() {
            tabs.push(LookTab::Speed);
        }
        if self.has_sound(clip.media) {
            tabs.push(LookTab::Audio);
        }
        tabs
    }

    /// Whether the right-hand panel has a clip's controls to show. Moving on to a clip without
    /// the open tool closes it, rather than showing a different tool nobody asked for.
    pub(super) fn looking_at(&self) -> Option<Clip> {
        let Some(RightPanel::Tool(tab)) = self.right_panel else {
            return None;
        };
        if !self.clip_tabs().contains(&tab) {
            return None;
        }
        self.selected.and_then(|id| self.project.tracks.clip(id))
    }

    /// A tool can't stay open with nothing to work on, so the panel goes to Captions at the same
    /// width and the picture stays where it is. It stays there until a tool is pressed.
    fn settle_right_panel(&mut self) {
        if let Some(RightPanel::Tool(tab)) = self.right_panel
            && !self.clip_tabs().contains(&tab)
        {
            self.right_panel = Some(RightPanel::Captions);
        }
    }

    /// A press on the rail: shows that panel, or closes it if it is already showing.
    fn press_rail(&mut self, panel: RightPanel) {
        self.right_panel = (self.right_panel != Some(panel)).then_some(panel);
    }

    /// Opens the right-hand panel on one of a clip's tools, from its right-click menu.
    pub(super) fn open_clip_panel(&mut self, id: ClipId, tab: LookTab) {
        self.selected = Some(id);
        self.selected_gap = None;
        self.selected_join = None;
        self.right_panel = Some(RightPanel::Tool(tab));
    }

    /// The rail down the right of the window. It never goes away, so selecting a clip can't move
    /// the picture: Captions is always on it, with the selected clip's tools under a line.
    pub(super) fn clip_rail(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        self.settle_right_panel();
        let tabs = self.clip_tabs();
        let frame = Frame::new().fill(palette.bg_app).inner_margin(Margin {
            left: 8,
            right: 8,
            top: 0,
            bottom: 8,
        });
        let compact = self.fit.compact_rails();
        let rail = egui::Panel::right("clip_rail")
            .exact_size(self.fit.rail_width())
            .show_separator_line(false)
            .frame(frame)
            .show(ui, |ui| {
                components::rail_scroll(ui, |ui| {
                    let open = self.right_panel == Some(RightPanel::Captions);
                    let hint = if open {
                        "Close Captions"
                    } else {
                        "Open Captions"
                    };
                    if components::rail_tab(
                        ui,
                        palette,
                        &icons::CAPTIONS,
                        "Captions",
                        "Captions",
                        open,
                        compact,
                    )
                    .on_hover_text(hint)
                    .clicked()
                    {
                        self.press_rail(RightPanel::Captions);
                    }
                    ui.add_space(4.0);
                    let (line, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().hline(
                        line.x_range(),
                        line.center().y,
                        Stroke::new(1.0, palette.border),
                    );
                    ui.add_space(4.0);
                    for (tab, name, short, icon) in &LOOK_TABS {
                        if !tabs.contains(tab) {
                            continue;
                        }
                        let panel = RightPanel::Tool(*tab);
                        let open = self.right_panel == Some(panel);
                        let hint = if open {
                            format!("Close {name}")
                        } else {
                            format!("Open {name}")
                        };
                        // The panel on the left has a Text button as well.
                        let spoken = if *tab == LookTab::Text {
                            "Edit text"
                        } else {
                            short
                        };
                        if components::rail_tab(ui, palette, icon, short, spoken, open, compact)
                            .on_hover_text(hint)
                            .clicked()
                        {
                            self.press_rail(panel);
                        }
                    }
                });
            });
        self.right_rail_rect = rail.response.rect;
    }

    /// Whatever the right-hand panel is showing, or nothing if it is closed.
    pub(super) fn show_right_panel(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        if self.right_panel == Some(RightPanel::Captions) {
            self.captions_panel(ui, palette);
        } else if let (Some(RightPanel::Tool(tab)), Some(clip)) =
            (self.right_panel, self.looking_at())
        {
            self.look_panel(ui, palette, clip, tab);
        } else {
            // A panel counts as one widget, and everything after it is numbered from there.
            // Without this, its coming and going would renumber the timeline, cancelling any drag
            // and closing any menu that was open on it at the time.
            ui.skip_ahead_auto_ids(1);
        }
    }

    /// Speed, in the right-hand panel. Its changes count the same as on the clip's menu.
    fn speed_controls(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let mut events = stage::StageEvents::default();
        if let Some(selected) = self.selected_speed() {
            stage::speed_menu(
                ui,
                palette,
                &selected,
                stage::ControlSize::PANEL,
                &mut events.speed,
            );
        }
        let pointer_down = ui.input(|input| input.pointer.any_down());
        self.apply_stage_events(events, pointer_down);
    }

    /// Volume, fades and the rest of a clip's sound, in the right-hand panel.
    fn audio_controls(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let mut events = stage::StageEvents::default();
        if let Some(selected) = self.selected_sound() {
            stage::sound_menu(
                ui,
                palette,
                &selected,
                stage::ControlSize::PANEL,
                &mut events,
            );
        }
        let pointer_down = ui.input(|input| input.pointer.any_down());
        self.apply_stage_events(events, pointer_down);
    }

    /// The panel with one of the selected clip's tools on it.
    fn look_panel(&mut self, ui: &mut egui::Ui, palette: &Palette, clip: Clip, tab: LookTab) {
        let frame = panel_card(palette.surface, Margin::same(14))
            .corner_radius(CornerRadius::same(PANEL_RADIUS));
        self.right_side_panel(ui, "look_panel", frame, |this, ui| {
            ui.horizontal(|ui| {
                let name = LOOK_TABS
                    .iter()
                    .find(|(listed, ..)| *listed == tab)
                    .map_or("", |(_, name, ..)| name);
                ui.label(RichText::new(name).font(fonts::strong(15.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let close = IconButton::new(palette, Kind::Ghost, icons::X, "Close look")
                        .size(PANEL_CLOSE_SIZE, 16.0);
                    if ui.add(close).clicked() {
                        this.right_panel = None;
                    }
                });
            });
            ui.add_space(10.0);
            match tab {
                LookTab::Text => {
                    if let Some((id, title)) = this.selected_title() {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| this.title_controls(ui, palette, id, &title));
                    }
                }
                LookTab::Filters => this.filter_cards(ui, palette, clip),
                LookTab::Effects => this.effect_cards(ui, palette, clip),
                LookTab::Colours => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| this.colour_controls(ui, palette, clip));
                }
                LookTab::Fade => this.fade_controls(ui, palette, clip),
                LookTab::Shape => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| this.shape_controls(ui, palette));
                }
                LookTab::Animate => this.animate_choices(ui, palette),
                LookTab::Speed => this.speed_controls(ui, palette),
                LookTab::Audio => this.audio_controls(ui, palette),
            }
        });
    }

    /// Gets the selected clip's picture for the filter cards, without holding up the window.
    fn source_for_filters(&mut self, ctx: &egui::Context, clip: Clip) {
        let same = self
            .look_pictures
            .source
            .as_ref()
            .is_some_and(|source| source.media == clip.media);
        if !same {
            let still = self.entry(clip.media).and_then(|entry| entry.still.clone());
            let path = self.entry(clip.media).map(|entry| entry.info.path.clone());
            let coming = match (&still, path) {
                (None, Some(path)) => {
                    let (sender, receiver) = channel();
                    let moment = clip.source_at(self.position().clamp(clip.start, clip.end()));
                    let repaint = ctx.clone();
                    let _ = thread::Builder::new()
                        .name("bareclip-filter-picture".to_owned())
                        .spawn(move || {
                            let picture = bareclip_media::PictureReader::open(&path)
                                .and_then(|mut reader| {
                                    reader.seek(moment)?;
                                    reader.next_picture()
                                })
                                .ok()
                                .flatten();
                            let _ = sender.send(picture);
                            repaint.request_repaint();
                        });
                    Some(receiver)
                }
                _ => None,
            };
            self.look_pictures.source = Some(FilterSource {
                media: clip.media,
                coming,
                picture: None,
                still,
            });
        }
        if let Some(source) = &mut self.look_pictures.source
            && let Some(picture) = source
                .coming
                .as_ref()
                .and_then(|coming| coming.try_recv().ok())
        {
            source.picture = picture;
            source.coming = None;
        }
    }

    fn filter_cards(&mut self, ui: &mut egui::Ui, palette: &Palette, clip: Clip) {
        self.source_for_filters(ui.ctx(), clip);
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.filter_search)
                .hint_text("Search filters")
                .desired_width(f32::INFINITY),
        );
        search.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Search filters")
        });
        ui.add_space(8.0);
        let wanted = self.filter_search.trim().to_lowercase();
        let mut listed = vec![Filter::None];
        listed.extend(FILTERS);
        listed.retain(|filter| filter.name().to_lowercase().contains(&wanted));
        let mut left_to_draw = CARDS_DRAWN_PER_FRAME;
        let mut picked = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                let card = (width - CARD_GAP) / CARD_COLUMNS as f32;
                for row in listed.chunks(CARD_COLUMNS) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = CARD_GAP;
                        for filter in row {
                            if self.filter_card(ui, palette, clip, *filter, card, &mut left_to_draw)
                            {
                                picked = Some(*filter);
                            }
                        }
                    });
                    ui.add_space(CARD_GAP);
                    // Its Intensity goes under the row it is on.
                    if clip.look.filter != Filter::None && row.contains(&clip.look.filter) {
                        let value =
                            f64::from(clip.look.filter_intensity) / f64::from(FILTER_INTENSITY_TOP);
                        if let Some(share) = share_slider(ui, palette, "Intensity", value) {
                            let intensity =
                                (share * f64::from(FILTER_INTENSITY_TOP)).round() as i32;
                            self.change_look(clip.id, |look| look.filter_intensity = intensity);
                        }
                        ui.add_space(CARD_GAP);
                    }
                }
            });
        if left_to_draw == 0 {
            ui.ctx().request_repaint();
        }
        // A new filter starts at its usual strength.
        if let Some(filter) = picked
            && filter != clip.look.filter
        {
            self.change_look(clip.id, |look| {
                look.filter = filter;
                look.filter_intensity = FILTER_INTENSITY_START;
            });
        }
    }

    /// The Effects tab: cards that turn effects on and off, several at once, with the open one's
    /// settings under its row.
    fn effect_cards(&mut self, ui: &mut egui::Ui, palette: &Palette, clip: Clip) {
        self.source_for_filters(ui.ctx(), clip);
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.effect_search)
                .hint_text("Search effects")
                .desired_width(f32::INFINITY),
        );
        search.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Search effects")
        });
        ui.add_space(8.0);
        let wanted = self.effect_search.trim().to_lowercase();
        let mut listed: Vec<Option<EffectKind>> = vec![None];
        listed.extend(EFFECTS.map(Some));
        listed.retain(|kind| {
            kind.map_or("None", EffectKind::name)
                .to_lowercase()
                .contains(&wanted)
        });
        if let Some(hover) = &mut self.look_pictures.effect_hover {
            hover.seen = false;
        }
        let mut left_to_draw = CARDS_DRAWN_PER_FRAME;
        let mut pressed = None;
        let mut settings_pressed = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                let card = (width - CARD_GAP) / CARD_COLUMNS as f32;
                for row in listed.chunks(CARD_COLUMNS) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = CARD_GAP;
                        for kind in row {
                            match self.effect_card(
                                ui,
                                palette,
                                clip,
                                *kind,
                                card,
                                &mut left_to_draw,
                            ) {
                                CardPress::Card => pressed = Some(*kind),
                                CardPress::Settings => settings_pressed = *kind,
                                CardPress::Nothing => {}
                            }
                        }
                    });
                    ui.add_space(CARD_GAP);
                    if let Some(open) = self.effect_settings
                        && clip.look.effects.is_on(open)
                        && row.contains(&Some(open))
                    {
                        self.effect_settings(ui, palette, clip, open);
                        ui.add_space(CARD_GAP);
                    }
                }
            });
        if self
            .look_pictures
            .effect_hover
            .is_some_and(|hover| !hover.seen)
        {
            self.look_pictures.effect_hover = None;
        }
        if left_to_draw == 0 {
            ui.ctx().request_repaint();
        }
        if let Some(kind) = settings_pressed {
            self.effect_settings = (self.effect_settings != Some(kind)).then_some(kind);
        }
        match pressed {
            Some(None) => {
                self.change_look(clip.id, |look| look.effects = Effects::default());
                self.effect_settings = None;
            }
            Some(Some(kind)) => {
                let on = !clip.look.effects.is_on(kind);
                self.change_look(clip.id, |look| look.effects.set(kind, on));
                // Turning one on shows its settings straight away.
                if on && !kind.controls().is_empty() {
                    self.effect_settings = Some(kind);
                } else if self.effect_settings == Some(kind) {
                    self.effect_settings = None;
                }
            }
            None => {}
        }
    }

    fn effect_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        clip: Clip,
        kind: Option<EffectKind>,
        width: f32,
        left_to_draw: &mut usize,
    ) -> CardPress {
        let picture_height = width * CARD_SHAPE;
        let (whole, response) = ui.allocate_exact_size(
            vec2(width, picture_height + CARD_NAME_HEIGHT),
            Sense::click(),
        );
        let name = kind.map_or("None", EffectKind::name);
        let on = kind.map_or(!clip.look.effects.any(), |kind| {
            clip.look.effects.is_on(kind)
        });
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, on, format!("Effect {name}"))
        });
        let picture = egui::Rect::from_min_size(whole.min, vec2(width, picture_height));
        if !ui.is_rect_visible(whole) {
            return press_of(response.clicked(), false);
        }
        let painter = ui.painter_at(whole);
        painter.rect_filled(picture, 6.0, palette.raised);
        let full = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        match kind {
            None => icons::paint(
                &painter,
                icons::square_at(picture.center(), 22.0),
                &icons::X,
                palette.text_muted,
            ),
            Some(kind) => {
                let live = if response.hovered() {
                    self.live_effect_card(ui.ctx(), kind)
                } else {
                    None
                };
                if let Some(live) = live {
                    painter.image(live, picture, full, Color32::WHITE);
                } else {
                    let key = (clip.media, kind);
                    if !self.look_pictures.effects.contains_key(&key) && *left_to_draw > 0 {
                        *left_to_draw -= 1;
                        self.draw_effect_card(ui.ctx(), key);
                    }
                    if let Some(texture) = self.look_pictures.effects.get(&key) {
                        painter.image(texture.id(), picture, full, Color32::WHITE);
                    }
                }
            }
        }
        let outline = if on {
            Some(palette.accent)
        } else if response.hovered() {
            Some(palette.text_muted)
        } else {
            None
        };
        if let Some(colour) = outline {
            painter.rect_stroke(
                picture,
                6.0,
                Stroke::new(2.0, colour),
                egui::StrokeKind::Inside,
            );
        }
        card_name(&painter, picture, name, palette.text_muted);
        // The settings button sits in the corner of an effect that is on and has settings.
        let mut settings_clicked = false;
        if let Some(kind) = kind
            && on
            && !kind.controls().is_empty()
        {
            let size = 22.0;
            let spot = egui::Rect::from_min_size(
                pos2(picture.right() - size - 4.0, picture.top() + 4.0),
                vec2(size, size),
            );
            let open = self.effect_settings == Some(kind);
            let kind_of_button = if open { Kind::Primary } else { Kind::Secondary };
            let button = IconButton::new(
                palette,
                kind_of_button,
                icons::SLIDERS_HORIZONTAL,
                "Effect settings",
            )
            .size(size, 14.0);
            settings_clicked = button
                .show_at(ui, egui::Id::unique("effect settings").with(kind), spot)
                .on_hover_text(format!("{} settings", kind.name()))
                .clicked();
        }
        press_of(response.clicked(), settings_clicked)
    }

    fn draw_effect_card(&mut self, ctx: &egui::Context, (media, kind): (MediaId, EffectKind)) {
        self.card_drawer();
        let look = effect_card_look(kind, card_moment(kind));
        let LookPictures {
            drawer: Some(drawer),
            source: Some(source),
            effects,
            ..
        } = &mut self.look_pictures
        else {
            return;
        };
        let picture: LayerPicture = match (&source.still, &source.picture) {
            (Some(still), _) => (&**still).into(),
            (None, Some(picture)) => picture.view().into(),
            (None, None) => return,
        };
        if let Some(drawn) = drawer.look_card(picture, look) {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [drawn.width as usize, drawn.height as usize],
                &drawn.rgba,
            );
            effects.insert(
                (media, kind),
                ctx.load_texture(
                    format!("effect-{media:?}-{kind:?}"),
                    image,
                    TextureOptions::LINEAR,
                ),
            );
        }
    }

    /// Plays an effect on its card once the pointer has rested on it, looping, and asks for the
    /// next frame.
    fn live_effect_card(
        &mut self,
        ctx: &egui::Context,
        kind: EffectKind,
    ) -> Option<egui::TextureId> {
        let now = ctx.input(|input| input.time);
        let hover = &mut self.look_pictures.effect_hover;
        match hover {
            Some(hover) if hover.kind == kind => hover.seen = true,
            _ => {
                *hover = Some(EffectHover {
                    kind,
                    since: now,
                    seen: true,
                });
            }
        }
        let since = hover.map_or(now, |hover| hover.since);
        let waited = now - since;
        if waited < CARD_HOVER_SECONDS {
            ctx.request_repaint_after(Duration::from_secs_f64(CARD_HOVER_SECONDS - waited));
            return None;
        }
        ctx.request_repaint();
        let seconds = ((waited - CARD_HOVER_SECONDS) % EFFECT_CARD_SECONDS) as f32;
        let look = effect_card_look(kind, seconds);
        self.card_drawer();
        let LookPictures {
            drawer: Some(drawer),
            source: Some(source),
            ..
        } = &mut self.look_pictures
        else {
            return None;
        };
        let picture: LayerPicture = match (&source.still, &source.picture) {
            (Some(still), _) => (&**still).into(),
            (None, Some(picture)) => picture.view().into(),
            (None, None) => return None,
        };
        drawer.live_look_card(picture, look)
    }

    /// One effect's settings, under the row its card is on.
    fn effect_settings(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        clip: Clip,
        kind: EffectKind,
    ) {
        let effects = clip.look.effects;
        for (index, control) in kind.controls().iter().enumerate() {
            let value = effects.value(kind, index);
            let changed = match *control {
                Control::Slider { name, .. } => {
                    let share = f64::from(value) / f64::from(SLIDER_TOP);
                    share_slider(ui, palette, name, share)
                        .map(|share| (share * f64::from(SLIDER_TOP)).round() as i32)
                }
                Control::Switch { name, .. } => {
                    ui.add_space(4.0);
                    ui.label(RichText::new(name).font(fonts::strong(13.0)));
                    ui.add_space(4.0);
                    let on = value != 0;
                    let pressed = ui
                        .add(components::CheckBox::new(palette, on, name))
                        .clicked();
                    ui.add_space(6.0);
                    pressed.then_some(i32::from(!on))
                }
                Control::Choice { name, options, .. } => {
                    ui.add_space(4.0);
                    ui.label(RichText::new(name).font(fonts::strong(13.0)));
                    ui.add_space(4.0);
                    let current = options.get(value as usize).copied().unwrap_or_default();
                    let label = format!("{name}: {current}");
                    let button = ui.add(components::Dropdown::new(
                        palette,
                        &label,
                        current,
                        ui.available_width(),
                    ));
                    let mut picked = None;
                    let menu_width = components::menu_width(&button);
                    egui::Popup::menu(&button).show(|ui| {
                        for (option, option_name) in options.iter().enumerate() {
                            let chosen = option as i32 == value;
                            if ui
                                .add(
                                    MenuItem::choice(palette, option_name, chosen)
                                        .width(menu_width),
                                )
                                .clicked()
                            {
                                picked = Some(option as i32);
                            }
                        }
                    });
                    ui.add_space(6.0);
                    picked
                }
                Control::Grid { name, .. } => {
                    ui.add_space(4.0);
                    ui.label(RichText::new(name).font(fonts::strong(13.0)));
                    ui.add_space(4.0);
                    let mut picked = None;
                    ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                    for row in 0..3 {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                            for column in 0..3 {
                                let spot = row * 3 + column;
                                let spot_name = GRID_NAMES[spot as usize];
                                let button =
                                    components::SpotButton::new(palette, spot_name, spot == value);
                                if ui.add(button).on_hover_text(spot_name).clicked() {
                                    picked = Some(spot);
                                }
                            }
                        });
                    }
                    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                    ui.add_space(6.0);
                    picked
                }
            };
            if let Some(new) = changed
                && new != value
            {
                self.change_look(clip.id, |look| look.effects.set_value(kind, index, new));
            }
        }
    }

    fn filter_card(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        clip: Clip,
        filter: Filter,
        width: f32,
        left_to_draw: &mut usize,
    ) -> bool {
        let picture_height = width * CARD_SHAPE;
        let (whole, response) = ui.allocate_exact_size(
            vec2(width, picture_height + CARD_NAME_HEIGHT),
            Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Filter {}", filter.name()),
            )
        });
        if !ui.is_rect_visible(whole) {
            return response.clicked();
        }
        let picture = egui::Rect::from_min_size(whole.min, vec2(width, picture_height));
        let painter = ui.painter_at(whole);
        painter.rect_filled(picture, 6.0, palette.raised);
        let key = (clip.media, filter);
        if !self.look_pictures.filters.contains_key(&key) && *left_to_draw > 0 {
            *left_to_draw -= 1;
            self.draw_filter_card(ui.ctx(), key);
        }
        if filter == Filter::None {
            icons::paint(
                &painter,
                icons::square_at(picture.center(), 22.0),
                &icons::X,
                palette.text_muted,
            );
        } else if let Some(texture) = self.look_pictures.filters.get(&key) {
            painter.image(
                texture.id(),
                picture,
                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let outline = if clip.look.filter == filter {
            Some(palette.accent)
        } else if response.hovered() {
            Some(palette.text_muted)
        } else {
            None
        };
        if let Some(colour) = outline {
            painter.rect_stroke(
                picture,
                6.0,
                Stroke::new(2.0, colour),
                egui::StrokeKind::Inside,
            );
        }
        card_name(&painter, picture, filter.name(), palette.text_muted);
        response.clicked()
    }

    fn draw_filter_card(&mut self, ctx: &egui::Context, (media, filter): (MediaId, Filter)) {
        if filter == Filter::None {
            return;
        }
        self.card_drawer();
        let LookPictures {
            drawer: Some(drawer),
            source: Some(source),
            filters,
            ..
        } = &mut self.look_pictures
        else {
            return;
        };
        let drawn = match (&source.still, &source.picture) {
            (Some(still), _) => drawer.filter_card((&**still).into(), filter),
            (None, Some(picture)) => drawer.filter_card(picture.view().into(), filter),
            (None, None) => return,
        };
        if let Some(drawn) = drawn {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [drawn.width as usize, drawn.height as usize],
                &drawn.rgba,
            );
            let name = format!("filter-{media:?}-{filter:?}");
            filters.insert(
                (media, filter),
                ctx.load_texture(name, image, TextureOptions::LINEAR),
            );
        }
    }

    fn colour_controls(&mut self, ui: &mut egui::Ui, palette: &Palette, clip: Clip) {
        let id = clip.id;
        let look = clip.look;
        let row = |editor: &mut Self,
                   ui: &mut egui::Ui,
                   name: &str,
                   value: i32,
                   apply: fn(&mut ClipLook, i32)| {
            if let Some(new) = adjust_slider(ui, palette, name, value) {
                editor.change_look(id, |look| apply(look, new));
            }
        };
        row(self, ui, "Exposure", look.exposure, |look, value| {
            look.exposure = value;
        });
        row(self, ui, "Contrast", look.contrast, |look, value| {
            look.contrast = value;
        });
        row(self, ui, "Saturation", look.saturation, |look, value| {
            look.saturation = value;
        });
        row(self, ui, "Temperature", look.temperature, |look, value| {
            look.temperature = value;
        });

        ui.add_space(6.0);
        ui.label(RichText::new("Transparency").font(fonts::strong(13.0)));
        ui.add_space(4.0);
        set_slider_look(ui, palette);
        ui.spacing_mut().slider_width = ui.available_width();
        let whole = f64::from(bareclip_core::placement::WHOLE);
        let mut see_through = 1.0 - f64::from(clip.placement.opacity) / whole;
        let slider = ui.add(
            egui::Slider::new(&mut see_through, 0.0..=1.0)
                .show_value(false)
                .trailing_fill(true),
        );
        slider.widget_info(|| {
            egui::WidgetInfo::slider(slider.enabled(), see_through * 100.0, "Transparency")
        });
        if slider.changed() {
            self.before_change();
            let opacity = ((1.0 - see_through) * whole).round() as i32;
            self.project.tracks.set_placement(
                id,
                Placement {
                    opacity,
                    ..clip.placement
                },
            );
        }
        if slider.drag_stopped() || slider.clicked() {
            slider.surrender_focus();
        }

        ui.add_space(12.0);
        let reset = ActionButton::new(palette, Kind::Secondary, "Reset")
            .icon(icons::ROTATE_CCW)
            .width(ui.available_width());
        if ui.add(reset).clicked() {
            // Only what this panel shows. The filter, effects and fades have panels of their own.
            self.change_look(id, |look| {
                look.exposure = 0;
                look.contrast = 0;
                look.saturation = 0;
                look.temperature = 0;
            });
            self.before_change();
            self.project.tracks.set_placement(
                id,
                Placement {
                    opacity: bareclip_core::placement::WHOLE,
                    ..clip.placement
                },
            );
        }
    }

    fn fade_controls(&mut self, ui: &mut egui::Ui, palette: &Palette, clip: Clip) {
        let longest = clip.duration().as_seconds() / 2.0;
        let id = clip.id;
        if let Some(seconds) = fade_row(ui, palette, "Fade in", clip.look.fade_in, longest) {
            let ticks = Ticks::from_seconds(seconds).0;
            self.change_look(id, |look| look.fade_in = ticks);
        }
        ui.add_space(8.0);
        if let Some(seconds) = fade_row(ui, palette, "Fade out", clip.look.fade_out, longest) {
            let ticks = Ticks::from_seconds(seconds).0;
            self.change_look(id, |look| look.fade_out = ticks);
        }
    }
}

/// Gets a slider ready, in BareClip's colours.
fn set_slider_look(ui: &mut egui::Ui, palette: &Palette) {
    let visuals = &mut ui.style_mut().visuals;
    visuals.widgets.inactive.bg_fill = palette.border_strong;
    visuals.widgets.hovered.bg_fill = palette.border_strong;
    visuals.widgets.active.bg_fill = palette.border_strong;
    visuals.selection.bg_fill = palette.accent;
}

/// A named slider from nothing to all, as a share. It gives the new share when moved.
fn share_slider(ui: &mut egui::Ui, palette: &Palette, name: &str, share: f64) -> Option<f64> {
    ui.add_space(4.0);
    ui.label(RichText::new(name).font(fonts::strong(13.0)));
    ui.add_space(4.0);
    set_slider_look(ui, palette);
    ui.spacing_mut().slider_width = ui.available_width();
    let mut shown = share;
    let slider = ui.add(
        egui::Slider::new(&mut shown, 0.0..=1.0)
            .show_value(false)
            .trailing_fill(true),
    );
    slider.widget_info(|| egui::WidgetInfo::slider(slider.enabled(), shown * 100.0, name));
    if slider.drag_stopped() || slider.clicked() {
        slider.surrender_focus();
    }
    ui.add_space(6.0);
    slider.changed().then_some(shown)
}

/// A named slider running from one end to the other with no change in the middle.
fn adjust_slider(ui: &mut egui::Ui, palette: &Palette, name: &str, value: i32) -> Option<i32> {
    ui.add_space(4.0);
    ui.label(RichText::new(name).font(fonts::strong(13.0)));
    ui.add_space(4.0);
    set_slider_look(ui, palette);
    ui.spacing_mut().slider_width = ui.available_width();
    let mut shown = f64::from(value) / f64::from(ADJUST_RANGE);
    let slider = ui.add(egui::Slider::new(&mut shown, -1.0..=1.0).show_value(false));
    slider.widget_info(|| egui::WidgetInfo::slider(slider.enabled(), shown, name));
    if slider.drag_stopped() || slider.clicked() {
        slider.surrender_focus();
    }
    ui.add_space(6.0);
    slider
        .changed()
        .then(|| (shown * f64::from(ADJUST_RANGE)).round() as i32)
}

/// A fade's name, its length as a number that can be typed over, and a slider.
fn fade_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    name: &str,
    ticks: i64,
    longest: f64,
) -> Option<f64> {
    let mut seconds = Ticks(ticks).as_seconds();
    let was = seconds;
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).font(fonts::strong(13.0)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::DragValue::new(&mut seconds)
                    .speed(0.05)
                    .range(0.0..=longest)
                    .max_decimals(2)
                    .suffix(" s"),
            );
        });
    });
    ui.add_space(4.0);
    set_slider_look(ui, palette);
    ui.spacing_mut().slider_width = ui.available_width();
    let top = longest.clamp(0.01, LONGEST_FADE_SLIDER_SECONDS.max(0.01));
    let mut on_slider = seconds.min(top);
    let slider = ui.add(
        egui::Slider::new(&mut on_slider, 0.0..=top)
            .show_value(false)
            .trailing_fill(true),
    );
    slider.widget_info(|| egui::WidgetInfo::slider(slider.enabled(), on_slider, name));
    if slider.changed() {
        seconds = on_slider;
    }
    if slider.drag_stopped() || slider.clicked() {
        slider.surrender_focus();
    }
    ((seconds - was).abs() > f64::EPSILON).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panels_have_something_to_list() {
        assert_eq!(FILTERS.len(), 49);
        let kinds: usize = TRANSITION_GROUPS.iter().map(|(_, kinds)| kinds.len()).sum();
        assert_eq!(kinds, 44);
    }
}
