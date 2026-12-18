use super::*;

#[test]
fn deliveries_catalog() {
    run(
        "deliveries_catalog",
        json!({}),
        &[
            "plan.created",
            "plan.edited",
            "plan.version_draft_created",
            "plan.version_draft_updated",
            "plan.version_draft_discarded",
            "plan.version_created",
            "plan.default_version_set",
            "price.edited",
        ],
        |s| {
            let item = s.item();
            let base = s.plan("Starter", json!([fee(&item, "Base")]));
            let plan = format!("/plans/{}", id(&base));
            let created = s.event("plan.created");
            assert_eq!(created["plan"], project(&base, "PlanMinified"));
            let edited = s.put(&plan, json!({"name":"Team"}));
            let event = s.event("plan.edited");
            assert_eq!(event["plan"], edited);
            assert_eq!(
                event["properties"]["previous_attributes"]["name"],
                "Starter"
            );
            let draft = format!("{plan}/draft");
            for (action, desc) in [("created", "Draft"), ("updated", "Revised")] {
                let saved = s.put(&draft, json!({"description":desc}));
                assert_eq!(saved["base_version"], 1);
                let event = s.event(&format!("plan.version_draft_{action}"));
                assert_eq!(event["plan"], project(&edited, "PlanMinified"));
                assert_eq!(
                    event["properties"],
                    json!({"base_version":1,"plan_version_description":desc})
                );
            }
            assert!(s.call("DELETE", &draft, Value::Null, 204).is_null());
            let discarded = s.event("plan.version_draft_discarded");
            assert_eq!(discarded["plan"]["id"], id(&base));
            assert_eq!(
                discarded["properties"],
                json!({"base_version":1,"plan_version_description":"Revised"})
            );
            let old = s.get(&plan);
            assert_eq!(old["has_draft"], false);
            assert_eq!(old["prices"], base["prices"]);
            let added = s.create(
                &format!("{plan}/versions"),
                json!({"version":2,"add_prices":[fee(&item,"Support")]}),
            );
            assert_eq!(added["prices"].as_array().unwrap().len(), 2);
            assert_eq!(added["version"], 2);
            let version = s.event("plan.version_created");
            assert_eq!(version["plan"], project(&edited, "PlanMinified"));
            assert_eq!(
                version["properties"]["plan_version_number"],
                added["version"]
            );
            assert_eq!(s.get(&plan)["version"], 1);
            let promoted = s.post(&format!("{plan}/set_default_version"), json!({"version":2}));
            assert_eq!(promoted["prices"], added["prices"]);
            let event = s.event("plan.default_version_set");
            assert_eq!(event["plan"]["id"], id(&base));
            assert_eq!(
                event["properties"],
                json!({"previous_default_version_number":1,"new_default_version_number":2})
            );
            let price = &promoted["prices"][0];
            let path = format!("/prices/{}", id(price));
            let update = json!({"metadata":{"department":"support"}});
            let tagged = s.put(&path, update.clone());
            assert_eq!(tagged["metadata"], update["metadata"]);
            assert_eq!(
                tagged["unit_config"]["unit_amount"],
                price["unit_config"]["unit_amount"]
            );
            assert_eq!(s.put(&path, update), tagged);
            let event = s.event("price.edited");
            assert_eq!(event["price"], tagged);
            assert_eq!(
                event["properties"]["previous_attributes"]["metadata"],
                price["metadata"]
            );
            let current = s.get(&plan);
            assert_eq!(current["version"], 2);
            assert_eq!(current["name"], "Team");
            assert_eq!(current["prices"][0], event["price"]);
            assert_eq!(current["prices"][1], added["prices"][1]);
        },
    )
}

#[test]
fn deliveries_migrations() {
    run(
        "deliveries_migrations",
        json!({}),
        &[
            "plan.migration_scheduled",
            "plan.migration_canceled",
            "plan.migration_started",
            "plan.migration_completed",
            "subscription.plan_version_change_scheduled",
            "subscription.plan_version_changed",
        ],
        |s| {
            s.customer();
            let item = s.item();
            let plan = s.plan("Team", json!([fee(&item, "Base")]));
            let sub = s.subscribe(&plan);
            let path = format!("/subscriptions/{}", id(&sub));
            s.create(
                &format!("/plans/{}/versions", id(&plan)),
                json!({"version":2,"add_prices":[fee(&item,"Support")]}),
            );
            let request = json!({"plan_id":id(&plan),"target_plan_version_number":2,
                "plan_version_numbers":[1],"effective_time":"end_of_invoice"});
            let schedule = |s: &mut Run| {
                let job = s.create("/migrations", request.clone());
                assert_eq!(job["status"], "not_started");
                let scheduled = s.event("plan.migration_scheduled");
                assert_eq!(scheduled["migration"], job);
                assert_eq!(scheduled["plan"]["id"], id(&plan));
                assert_eq!(
                    scheduled["properties"],
                    json!({"source_version":1,"target_version":2,"num_subscriptions_to_update":null})
                );
                format!("/migrations/{}", id(&job))
            };
            let first = schedule(s);
            let canceled = s.post(&format!("{first}/cancel"), Value::Null);
            let event = s.event("plan.migration_canceled");
            assert_eq!(event["migration"], canceled);
            assert_eq!(event["migration"]["status"], "canceled");
            assert_eq!(event["properties"]["num_subscriptions_migrated"], 0);
            let next = schedule(s);
            s.advance("2026-03-01T00:05:00Z");
            let batch = s.batch(&[
                "plan.migration_started",
                "plan.migration_completed",
                "subscription.plan_version_change_scheduled",
            ]);
            let start = &batch["plan.migration_started"];
            let done = &batch["plan.migration_completed"];
            assert_eq!(start["migration"]["status"], "in_progress");
            assert_eq!(start["migration"]["id"], done["migration"]["id"]);
            assert_eq!(start["properties"]["num_subscriptions_to_update"], 1);
            assert_eq!(done["migration"], s.get(&next));
            assert_eq!(done["migration"]["status"], "completed");
            assert_eq!(
                done["properties"],
                json!({"source_version":1,"target_version":2,"num_subscriptions_to_update":1,
                    "num_subscriptions_migrated":1,"num_subscriptions_failed":0,"num_subscriptions_skipped":0})
            );
            let pending = &batch["subscription.plan_version_change_scheduled"];
            let delta = json!({"effective_date":APRIL,"previous_plan_version_number":1,"new_plan_version_number":2});
            assert_eq!(pending["properties"], delta);
            assert_eq!(pending["subscription"], s.get(&path));
            assert_eq!(pending["subscription"]["plan"]["version"], 1);
            s.advance(APRIL);
            let changed = s.event("subscription.plan_version_changed");
            assert_eq!(changed["created_at"], APRIL);
            assert_eq!(changed["properties"], delta);
            assert_eq!(changed["subscription"], s.get(&path));
            assert_eq!(changed["subscription"]["plan"]["version"], 2);
            let bills = s.get("/invoices");
            assert_eq!(rows(&bills).len(), 2);
            assert_eq!(bills["data"][1]["total"], "60.00");
            assert_eq!(bills["data"][0]["total"], "120.00");
            assert_eq!(bills["data"][0]["subscription"]["id"], id(&sub));
        },
    )
}

#[test]
fn deliveries_lifecycle() {
    run(
        "deliveries_lifecycle",
        json!({}),
        &[
            "subscription.created",
            "subscription.started",
            "subscription.edited",
            "subscription.fixed_fee_quantity_updated",
            "subscription.cancellation_scheduled",
            "subscription.cancellation_unscheduled",
            "subscription.ended",
        ],
        |s| {
            s.customer();
            let item = s.item();
            let plan = s.plan("Team", json!([fee(&item, "Base")]));
            let sub = s.subscribe(&plan);
            let path = format!("/subscriptions/{}", id(&sub));
            let batch = s.batch(&["subscription.created", "subscription.started"]);
            for name in ["subscription.created", "subscription.started"] {
                assert_eq!(batch[name]["subscription"], sub);
                assert_eq!(batch[name]["subscription"]["status"], "active");
            }
            let edited = s.put(&path, json!({"metadata":{"team":"support"}}));
            assert_eq!(edited["metadata"]["team"], "support");
            let event = s.event("subscription.edited");
            assert_eq!(event["subscription"], edited);
            assert_eq!(
                event["properties"]["previous_attributes"]["metadata"],
                sub["metadata"]
            );
            let cancel = |s: &mut Run, end: &str| {
                let scheduled = s.post(
                    &format!("{path}/cancel"),
                    json!({"cancel_option":"requested_date","cancellation_date":end}),
                );
                let event = s.event("subscription.cancellation_scheduled");
                assert_eq!(event["subscription"], scheduled);
                assert_eq!(scheduled["end_date"], end);
                assert_eq!(event["properties"]["cancellation_date"], end);
            };
            cancel(s, APRIL);
            let restored = s.post(&format!("{path}/unschedule_cancellation"), Value::Null);
            let undo = s.event("subscription.cancellation_unscheduled");
            assert_eq!(undo["subscription"], restored);
            assert!(restored["end_date"].is_null());
            assert_eq!(undo["properties"]["original_cancellation_date"], APRIL);
            let price = &sub["price_intervals"][0]["price"]["id"];
            let changed = s.post(
                &format!("{path}/update_fixed_fee_quantity"),
                json!({"price_id":price,"quantity":2,"change_option":"upcoming_invoice"}),
            );
            let event = s.event("subscription.fixed_fee_quantity_updated");
            assert_eq!(event["subscription"], changed);
            assert_eq!(
                event["properties"],
                json!({"price_id":price,"old_quantity":1,"new_quantity":2,"effective_date":APRIL})
            );
            cancel(s, MAY);
            s.advance(MAY);
            let ended = s.event("subscription.ended");
            assert_eq!(ended["created_at"], MAY);
            assert_eq!(ended["subscription"], s.get(&path));
            assert_eq!(ended["subscription"]["status"], "ended");
            let bills = s.get("/invoices");
            assert_eq!(rows(&bills).len(), 2);
            assert_eq!(bills["data"][1]["total"], "60.00");
            assert_eq!(bills["data"][0]["total"], "120.00");
            assert_eq!(bills["data"][0]["line_items"][0]["quantity"], 2);
        },
    )
}

#[test]
fn deliveries_trial() {
    run(
        "deliveries_trial",
        json!({}),
        &[
            "subscription.trial_ended",
            "subscription.plan_change_scheduled",
            "subscription.plan_changed",
        ],
        |s| {
            s.customer();
            let item = s.item();
            let base = s.plan("Team", json!([fee(&item, "Base")]));
            let upgrade = s.plan("Plus", json!([fee(&item, "Plus"), fee(&item, "Support")]));
            let sub = s.create(
                "/subscriptions",
                json!({"external_customer_id":"buyer","plan_id":id(&base),"trial_duration_days":3}),
            );
            let path = format!("/subscriptions/{}", id(&sub));
            let end = "2026-03-04T00:00:00Z";
            assert_eq!(sub["trial_info"]["end_date"], end);
            assert!(rows(&s.get("/invoices")).is_empty());
            s.advance(end);
            let trial = s.event("subscription.trial_ended");
            assert_eq!(trial["created_at"], end);
            assert_eq!(trial["subscription"], s.get(&path));
            let scheduled = s.post(
                &format!("{path}/schedule_plan_change"),
                json!({"plan_id":id(&upgrade),"change_option":"requested_date","change_date":"2026-04-01"}));
            let event = s.event("subscription.plan_change_scheduled");

            assert_eq!(event["subscription"], scheduled);
            assert_eq!(
                event["properties"],
                json!({"previous_plan_id":id(&base),"new_plan_id":id(&upgrade),"change_date":APRIL})
            );
            s.advance(APRIL);
            let changed = s.event("subscription.plan_changed");
            assert_eq!(changed["created_at"], APRIL);
            assert_eq!(changed["properties"]["previous_plan_id"], id(&base));
            assert_eq!(changed["subscription"], s.get(&path));
            assert_eq!(changed["subscription"]["plan"]["id"], id(&upgrade));
            s.advance("2026-04-01T00:00:01Z");
            let bills = s.get("/invoices");
            assert_eq!(bills["data"][0]["total"], "120.00");
            assert_eq!(bills["data"][0]["subscription"]["id"], id(&sub));
        },
    )
}
