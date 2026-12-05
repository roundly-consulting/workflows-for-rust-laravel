//! The service provider: config, translations, the API, migrations, commands, the registries
//! (step types, subjects, calendars, escalation actions, event mappings) and the bridges.

use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::embed::Embedded;
use laravel::event::Event;
use laravel::foundation::ServiceProvider;
use package_toolkit_for_rust_laravel::{reference, translation};

use crate::NAMESPACE;
use crate::calendars::{BusinessCalendar, CalendarRegistry};
use crate::config::WorkflowsConfig;
use crate::contract::WorkflowsApi;
use crate::engine::escalations::{EscalationAction, EscalationActions};
use crate::engine::{ExceptionMapper, ExceptionMappers};
use crate::error::WorkflowsError;
use crate::listeners::{EventMappings, MappedEvent, WorkflowEvent};
use crate::manager::WorkflowsManager;
use crate::steps::{StepCatalogue, StepType};
use crate::subjects::{Subjects, WorkflowSubject};

static LANG: Embedded = laravel::embed!("resources/lang");

laravel::db::migrations!(fn migrations = "database/migrations");

/// The registries a registration writes to.
struct Registries<'a> {
    catalogue: &'a StepCatalogue,
    subjects: &'a Subjects,
    calendars: &'a CalendarRegistry,
    escalations: &'a EscalationActions,
    mappings: &'a EventMappings,
    exceptions: &'a ExceptionMappers,
}

type Registration = Arc<dyn Fn(&Registries<'_>) + Send + Sync>;
type Listening = Arc<dyn Fn(&mut Registrar) + Send + Sync>;

/// Registers the package: config, translations, the API (`dyn WorkflowsApi`), migrations, the
/// `workflows:*` commands, and the host's subject types, step types, calendars, escalation
/// actions and mapped events.
///
/// ```ignore
/// providers.add(
///     WorkflowsServiceProvider::new()
///         .subject::<PurchaseRequest>()
///         .users::<User>()
///         .step(Arc::new(SendInvoiceStep))
///         .map_event::<OrderPlaced>("order.placed", |event| {
///             MappedEvent::new().subject(&event.order).idempotency(event.order.id)
///         }),
/// );
/// ```
#[derive(Clone, Default)]
pub struct WorkflowsServiceProvider {
    registrations: Vec<Registration>,
    listeners: Vec<Listening>,
    /// The host-event listeners by event type: mapping a type again replaces its listener.
    events: Vec<(&'static str, Listening)>,
}

impl fmt::Debug for WorkflowsServiceProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkflowsServiceProvider")
            .field("registrations", &self.registrations.len())
            .field("listeners", &self.listeners.len())
            .field("events", &self.events.len())
            .finish()
    }
}

impl WorkflowsServiceProvider {
    /// The provider, with nothing registered yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the subject type `M` and re-checks its condition waits on every update and
    /// cancels its instances on delete (the PHP `HasWorkflows` trait).
    #[must_use]
    pub fn subject<M: WorkflowSubject + Clone>(mut self) -> Self {
        self.registrations.push(Arc::new(|registries| {
            registries.subjects.register::<M>();
            registries.subjects.observe::<M>();
        }));
        self.listeners.push(Arc::new(|app| {
            app.events().listen(crate::listeners::subject_updated::<M>);
            app.events().listen(crate::listeners::subject_deleted::<M>);
        }));
        self
    }

    /// Registers the team-scoped subject type `M`: its team owns it (the PHP teams bridge's
    /// owner resolver).
    #[cfg(feature = "teams")]
    #[must_use]
    pub fn team_subject<M: WorkflowSubject + Clone + teams_for_rust_laravel::BelongsToTeam>(mut self) -> Self {
        self = self.subject::<M>();
        self.registrations.push(Arc::new(|registries| {
            crate::bridges::teams::owned_by_team::<M>(registries.subjects);
        }));
        self
    }

    /// Sets the user model `U` that parties and approvers resolve to.
    #[must_use]
    pub fn users<U: crate::subjects::WorkflowUser>(mut self) -> Self {
        self.registrations
            .push(Arc::new(|registries| registries.subjects.users::<U>()));
        self
    }

    /// Registers a host step type.
    #[must_use]
    pub fn step(mut self, step: Arc<dyn StepType>) -> Self {
        self.registrations.push(Arc::new(move |registries| {
            if let Err(error) = registries.catalogue.register(step.clone()) {
                registries.catalogue.record(error);
            }
        }));
        self
    }

    /// Registers the business calendar `name`: `resolver` receives the owner and the zone.
    #[must_use]
    pub fn calendar<F, Fut>(mut self, name: &str, resolver: F) -> Self
    where
        F: Fn(Option<package_toolkit_for_rust_laravel::reference::ModelRef>, String) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<Arc<dyn BusinessCalendar>, WorkflowsError>> + Send + 'static,
    {
        let name = name.to_owned();
        self.registrations.push(Arc::new(move |registries| {
            registries.calendars.register(&name, resolver.clone());
        }));
        self
    }

    /// Registers the escalation action type `kind`.
    #[must_use]
    pub fn escalation_action(mut self, kind: &str, action: Arc<dyn EscalationAction>) -> Self {
        let kind = kind.to_owned();
        self.registrations.push(Arc::new(move |registries| {
            registries.escalations.register(&kind, action.clone());
        }));
        self
    }

    /// Maps the host event `E` to the workflow event `key` (the PHP `workflows.events` config):
    /// every dispatch of `E` emits `key` with what `mapper` reads off it. Failures are logged,
    /// never thrown back at the dispatcher.
    #[must_use]
    pub fn map_event<E, F>(mut self, key: &str, mapper: F) -> Self
    where
        E: Send + Sync + 'static,
        F: Fn(&E) -> MappedEvent + Send + Sync + 'static,
    {
        let key = key.to_owned();
        let name = std::any::type_name::<E>();
        let mapper = Arc::new(mapper);
        {
            let key = key.clone();
            self.registrations
                .push(Arc::new(move |registries| registries.mappings.record(name, &key)));
        }
        self.listen_once(
            name,
            Arc::new(move |app| {
                let key = key.clone();
                let mapper = mapper.clone();
                app.events().listen(move |event: Event<E>| {
                    let payload = mapper(&event);
                    let key = key.clone();
                    async move { report(crate::listeners::emit_mapped(key, payload).await) }
                });
            }),
        );
        self
    }

    /// Keeps one listener per host event type: the last mapping wins, as PHP's config does.
    fn listen_once(&mut self, name: &'static str, listening: Listening) {
        self.events.retain(|(event, _)| *event != name);
        self.events.push((name, listening));
    }

    /// Adds a mapper the engine asks, before its own mapping, what a step's framework error records
    /// as (PHP `ExceptionMap::register`). Mappers live in this application's container.
    #[must_use]
    pub fn map_exceptions(mut self, mapper: ExceptionMapper) -> Self {
        self.registrations.push(Arc::new(move |registries| {
            registries.exceptions.register(mapper.clone());
        }));
        self
    }

    /// Listens for the self-describing host event `E`.
    #[must_use]
    pub fn listen_event<E: WorkflowEvent>(mut self) -> Self {
        let name = std::any::type_name::<E>();
        self.registrations
            .push(Arc::new(move |registries| registries.mappings.record(name, "*")));
        self.listen_once(
            name,
            Arc::new(|app| {
                app.events().listen(|event: Event<E>| async move {
                    report(crate::listeners::emit_self_described(event).await)
                });
            }),
        );
        self
    }
}

/// A mapped event never fails the host's dispatch (PHP `EmitMappedEvent` reports and carries on).
#[allow(clippy::unnecessary_wraps)] // the listener signature wants a Result
fn report(result: laravel::Result<()>) -> laravel::Result<()> {
    if let Err(error) = result {
        tracing::error!(error = %error, "a mapped event failed to emit");
    }
    Ok(())
}

impl ServiceProvider for WorkflowsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        package_toolkit_for_rust_laravel::configure(config, env);
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        translation::register(NAMESPACE, &LANG);
        reference::register_default(app);
        app.instance_as(Arc::new(WorkflowsManager) as Arc<dyn WorkflowsApi>);
        let catalogue = StepCatalogue::default();
        let subjects = Subjects::default();
        let calendars = CalendarRegistry::default();
        let escalations = EscalationActions::default();
        let mappings = EventMappings::default();
        let exceptions = ExceptionMappers::default();
        crate::bridges::register(app, &catalogue, &calendars, &escalations, &exceptions);
        let registries = Registries {
            catalogue: &catalogue,
            subjects: &subjects,
            calendars: &calendars,
            escalations: &escalations,
            mappings: &mappings,
            exceptions: &exceptions,
        };
        for registration in &self.registrations {
            registration(&registries);
        }
        for listening in self
            .listeners
            .iter()
            .chain(self.events.iter().map(|(_, listening)| listening))
        {
            listening(app);
        }
        app.instance(catalogue);
        app.instance(subjects);
        app.instance(calendars);
        app.instance(escalations);
        app.instance(mappings);
        app.instance(exceptions);
        if app.config().section::<WorkflowsConfig>().run_migrations {
            app.migrations().add(migrations());
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<WorkflowsConfig>().clone();
        config.validate().map_err(WorkflowsError::from)?;
        // A bad registration fails the boot, as the PHP registries throw at registration.
        if let Some(error) = app.resolve::<StepCatalogue>().await?.take_errors().into_iter().next() {
            return Err(error.into());
        }
        // The `webhook` step exists once something delivers (PHP `Adapters::webhooks()`).
        let catalogue = app.resolve::<StepCatalogue>().await?;
        if crate::contracts::webhooks().await.is_some() && !catalogue.has("webhook") {
            catalogue.register_builtin(Arc::new(crate::steps::WebhookStep))?;
        }
        if let Some(error) = app.resolve::<Subjects>().await?.errors().into_iter().next() {
            return Err(WorkflowsError::InvalidConfiguration(error).into());
        }
        Ok(())
    }
}
