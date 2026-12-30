use super::*;
use crate::audio::asio::{Host, Outcome};

impl ShoalApp {
    pub(crate) fn refresh_output_devices(&mut self) {
        let mut devices = list_output_devices();
        self.asio_state = Host::scan(&devices);
        // A refresh must not reroute an active stream or select the newly installed driver.
        let current = &self.output_devices[self.selected_device];
        self.selected_device = devices
            .iter()
            .position(|d| d.key() == current.key())
            .unwrap_or_else(|| {
                let mut missing = current.clone();
                if !missing.host_id.is_empty() {
                    missing.display_name = format!("Недоступно · {}", missing.raw_name);
                }
                devices.push(missing);
                devices.len() - 1
            });
        self.output_devices = devices;
    }

    pub(super) fn poll_asio(&mut self, ctx: &Context) {
        let Some(rx) = &self.asio_rx else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                return;
            }
            Err(TryRecvError::Disconnected) => {
                Outcome::Failed("Установщик завершился без результата.".into())
            }
        };
        self.asio_rx = None;
        self.refresh_output_devices();
        match result {
            Outcome::Installed if self.asio_state.installed_visible() => self.show_toast(
                "ASIO4ALL установлен. Выберите ASIO · ASIO4ALL.",
                ToastKind::Success,
            ),
            Outcome::Installed => self.show_toast(
                "Хост пока не видит ASIO4ALL. Проверьте драйвер снова или перезапустите Shoal.",
                ToastKind::Warn,
            ),
            Outcome::Cancelled => self.show_toast("Установка отменена.", ToastKind::Info),
            Outcome::Failed(e) => self.show_toast(e, ToastKind::Error),
        }
    }

    pub(super) fn confirm_asio(&mut self, ctx: &Context) {
        let dialog = egui::Modal::new(Id::unique("asio4all_confirm")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Установить ASIO4ALL?");
            ui.label(
                "Будет установлен внешний драйвер ASIO4ALL через WinGet или с сайта asio4all.org. ",
            );
            ui.label("Windows может запросить права администратора. Текущий выход не изменится.");
            ui.horizontal(|ui| {
                if ui.button("Отмена").clicked() {
                    self.asio_confirm = false;
                }
                if ui.button("Продолжить").clicked() {
                    self.asio_confirm = false;
                    self.asio_rx = self.asio_state.install();
                    ctx.request_repaint();
                }
            });
        });
        if dialog.should_close() {
            self.asio_confirm = false;
        }
    }
}
