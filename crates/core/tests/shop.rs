//! `examples/shop` on a real cluster: an Ingress, Deployments, a database and
//! requests counted by Prometheus. Recorded with `bicuspid watch --save` while
//! Helm applied `values/2-api.yaml`, `3-green.yaml` and `4-switch.yaml`.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use bicuspid_core::{
    assess::{Assessment, Level, Verdict},
    collect::Snapshot,
    map::{Map, Role},
    object::ObjectId,
    recording::Recording,
    report,
    scene::story,
    watch::{StepState, Watch},
};
use serde_json::{Value, json};

fn open(text: &str) -> (Recording, Assessment, Watch) {
    let recording = Recording::parse(text).unwrap();
    let assessment = recording.review.as_ref().unwrap().assess();
    let watch = Recording::parse(text).unwrap().watch().unwrap();
    assert!(watch.is_finished());
    assert!(
        watch
            .steps()
            .iter()
            .all(|step| step.state == StepState::Done),
        "{:#?}",
        watch.steps()
    );
    (recording, assessment, watch)
}

fn titles(assessment: &Assessment, level: Level) -> Vec<&str> {
    let of = assessment.findings.iter().filter(|it| it.level == level);
    of.map(|finding| finding.title.as_str()).collect()
}

fn texts(watch: &Watch) -> Vec<&str> {
    watch
        .events
        .iter()
        .map(|event| event.text.as_str())
        .collect()
}

fn deployment(name: &str) -> ObjectId {
    ObjectId::new("Deployment", name)
}

#[test]
fn a_rolling_update_of_something_inside() {
    let (recording, assessment, watch) = open(include_str!("recordings/rolling.jsonl"));
    assert_eq!(assessment.verdict, Verdict::Clear);
    assert_eq!(titles(&assessment, Level::Caution), [""; 0]);
    assert_eq!(
        titles(&assessment, Level::Note),
        ["shop-api の 3 台が、順に入れ替わります"]
    );
    // A request does not stay with a Pod, so nothing is left in one that stops.
    let stopped = texts(&watch)
        .iter()
        .filter(|text| text.ends_with("が停止"))
        .count();
    assert_eq!(stopped, 3);
    assert!(!texts(&watch).iter().any(|text| text.contains("残っていた")));
    let beats = story(recording.review.as_ref().unwrap());
    assert_eq!(
        beats[2].text,
        "いま接続を受けている Pod には触れません。shop-api は、順に新しい Pod へ入れ替わっていきます。"
    );
    // The old Pods keep their version until they are gone.
    let versions = |at: usize| {
        let api = beats[at].scene.map.group(&deployment("shop-api")).unwrap();
        let pods: Vec<&str> = api.pods.iter().map(|pod| pod.tag.as_str()).collect();
        (api.tag.as_str(), pods.join(" "))
    };
    assert_eq!(
        versions(1),
        ("7.0.0 → 7.1.0", "7.0.0 7.0.0 7.0.0".to_owned())
    );
    assert_eq!(versions(2), ("7.1.0", "7.0.0 7.0.0 7.0.0 7.1.0".to_owned()));
    assert_eq!(versions(3), ("7.1.0", "7.1.0 7.1.0 7.1.0".to_owned()));
}

#[test]
fn the_other_half_starts_and_takes_over() {
    let (recording, assessment, _) = open(include_str!("recordings/green.jsonl"));
    // The api runs the same image already, which says nothing about the pair.
    assert_eq!(assessment.verdict, Verdict::Clear);
    let after = Map::now(recording.states.last().unwrap());
    let green = after.group(&deployment("shop-web-green")).unwrap();
    assert_eq!(green.role, Role::Standby);

    let (recording, assessment, _) = open(include_str!("recordings/switch.jsonl"));
    assert_eq!(
        titles(&assessment, Level::Caution),
        ["入口の切り替えと同時に、前の側が止まります"]
    );
    let summary = |at: usize| Map::now(&recording.states[at]).summary();
    assert_eq!(
        summary(0),
        "外からの接続は shop-web-blue（3 台）が受けています。shop-web-green（3 台）は待機中です。いまは合わせて 54 リクエスト/秒です。"
    );
    assert_eq!(
        summary(recording.states.len() - 1),
        "外からの接続は shop-web-green（3 台）が受けています。いまは合わせて 50 リクエスト/秒です。"
    );
}

/// What the rules say about a rolling update of the api once `edit` has
/// changed the objects before and after it, and the cluster.
fn judged(edit: impl FnOnce(&mut Value)) -> Vec<(&'static str, Level, String)> {
    let findings = assessed(edit).findings;
    findings
        .into_iter()
        .map(|it| {
            (
                it.rule,
                it.level,
                format!("{} {}", it.title, it.evidence.join(" ")),
            )
        })
        .collect()
}

fn assessed(edit: impl FnOnce(&mut Value)) -> Assessment {
    let review = Recording::parse(include_str!("recordings/rolling.jsonl"))
        .unwrap()
        .review;
    let mut review = serde_json::to_value(review).unwrap();
    edit(&mut review);
    Snapshot::parse(&review.to_string()).unwrap().assess()
}

fn service<'a>(review: &'a mut Value, side: &str, name: &str) -> &'a mut Value {
    let mut all = review[side].as_array_mut().unwrap().iter_mut();
    all.find(|object| object["metadata"]["name"] == name && object["kind"] == "Service")
        .unwrap()
}

fn container<'a>(review: &'a mut Value, side: &str, name: &str) -> &'a mut Value {
    &mut object(review, side, name)["spec"]["template"]["spec"]["containers"][0]
}

fn object<'a>(review: &'a mut Value, side: &str, name: &str) -> &'a mut Value {
    let mut all = review[side].as_array_mut().unwrap().iter_mut();
    all.find(|object| object["metadata"]["name"] == name && object["spec"]["template"].is_object())
        .unwrap()
}

fn add(review: &mut Value, side: &str, object: Value) {
    review[side].as_array_mut().unwrap().push(object);
}

#[track_caller]
fn finds(found: &[(&str, Level, String)], rule: &str, level: Level, words: &str) {
    assert!(
        found
            .iter()
            .any(|it| it.0 == rule && it.1 == level && it.2.contains(words)),
        "{rule} {level:?} {words}: {found:#?}"
    );
}

/// One program has rules of its own. A release without it never hears of them.
#[test]
fn nothing_is_told_of_a_program_that_is_not_there() {
    for text in [
        include_str!("recordings/rolling.jsonl"),
        include_str!("recordings/green.jsonl"),
        include_str!("recordings/switch.jsonl"),
    ] {
        let (recording, _, watch) = open(text);
        let review = recording.review.unwrap().review();
        let told = report::text(&review) + &texts(&watch).join("\n");
        for word in ["moq", "リレー", "GOAWAY", "セッション"] {
            assert!(!told.contains(word), "{word}: {told}");
        }
    }
}

#[test]
fn rules_that_any_release_needs() {
    let plain = judged(|_| {});
    assert_eq!(plain.len(), 1, "{plain:#?}");

    let found = judged(|review| {
        let pods = &mut review["live"]["known"]["pods"];
        let mut pods = pods.as_array_mut().unwrap().iter_mut();
        let pod = pods
            .find(|pod| pod["workload"]["name"] == "shop-api")
            .unwrap();
        pod["ready"] = false.into();
        pod["problem"] = "CrashLoopBackOff".into();
    });
    finds(
        &found,
        "health",
        Level::Caution,
        "shop-api: 3 台のうち 2 台が Ready（",
    );

    let found = judged(|review| {
        for (side, flag) in [("before", "off"), ("after", "on")] {
            add(
                review,
                side,
                json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "flags"}, "data": {"LOG_LEVEL": flag}}),
            );
            object(review, side, "shop-worker")["spec"]["template"]["spec"]["containers"][0]["envFrom"] =
                json!([{"configMapRef": {"name": "flags"}}]);
        }
    });
    finds(
        &found,
        "stale-settings",
        Level::Caution,
        "ConfigMap/flags を読む shop-worker",
    );

    let found = judged(|review| {
        let web = object(review, "after", "shop-web-blue");
        web["spec"]["template"]["spec"]["containers"][0]["readinessProbe"] = Value::Null;
    });
    finds(&found, "readiness", Level::Caution, "shop-web-blue");

    let found = judged(|review| {
        object(review, "after", "shop-api")["spec"]["template"]["spec"]["nodeSelector"] =
            json!({"cloud.google.com/gke-nodepool": "gpu"});
    });
    finds(&found, "placement", Level::Unknown, "gke-nodepool=gpu");

    let scaler = |most: u32| {
        json!({"apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler", "metadata": {"name": "web"},
        "spec": {"scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "shop-web-blue"}, "minReplicas": 2, "maxReplicas": most}})
    };
    let found = judged(|review| {
        add(review, "before", scaler(9));
        add(review, "after", scaler(6));
        let objects = &mut review["live"]["known"];
        object(objects, "objects", "shop-web-blue")["spec"]["replicas"] = 5.into();
    });
    finds(&found, "autoscaler", Level::Caution, "いま 5 台 → 3 台");
    finds(&found, "autoscaler", Level::Caution, "maxReplicas");

    let found = judged(|review| {
        add(
            review,
            "hooks",
            json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": "migrate", "annotations": {"helm.sh/hook": "pre-upgrade"}}}),
        );
    });
    finds(&found, "hooks", Level::Note, "適用の前: Job/migrate");

    let found = judged(|review| {
        object(review, "after", "shop-worker")["spec"]["replicas"] = 0.into();
    });
    finds(&found, "stop", Level::Caution, "shop-worker が止まります");

    let found = judged(|review| {
        let api = object(review, "after", "shop-api");
        api["spec"]["template"]["spec"]["containers"][0]["image"] = "example.com/api:latest".into();
    });
    finds(&found, "image", Level::Caution, "example.com/api:latest");
}

/// The Pods run, and yet nobody reaches them.
#[test]
fn a_port_that_leads_nowhere() {
    let found = judged(|review| {
        container(review, "after", "shop-web-blue")["ports"][0]["name"] = "web".into();
    });
    finds(&found, "entry", Level::Stop, "shop-web:80: shop-web-blue →");
    finds(
        &found,
        "entry",
        Level::Stop,
        "targetPort http: shop-web-blue",
    );
    assert!(
        !found
            .iter()
            .any(|it| it.2.contains("shop-api の targetPort"))
    );

    let found = judged(|review| {
        service(review, "after", "shop-web")["spec"]["ports"][0]["targetPort"] = "web".into();
    });
    finds(
        &found,
        "entry",
        Level::Stop,
        "targetPort web: shop-web-blue",
    );
    assert!(!found.iter().any(|it| it.0 == "addresses"), "{found:#?}");

    let found = judged(|review| {
        service(review, "after", "shop-api")["spec"]["ports"][0]["targetPort"] = "web".into();
    });
    finds(&found, "entry", Level::Caution, "targetPort web: shop-api");

    let found = judged(|review| {
        for (side, port) in [("before", "http"), ("after", "web")] {
            let to = json!({"service": {"name": "shop-web", "port": {"name": port}}});
            add(
                review,
                side,
                json!({"apiVersion": "networking.k8s.io/v1", "kind": "Ingress", "metadata": {"name": "shop"},
                    "spec": {"rules": [{"host": "shop.example.com", "http": {"paths": [{"path": "/", "backend": to}]}}]}}),
            );
        }
    });
    finds(
        &found,
        "entry",
        Level::Stop,
        "Ingress/shop shop.example.com/",
    );
    assert!(!found.iter().any(|it| it.0 == "addresses"), "{found:#?}");

    // A new one, with a slip in the label it asks for.
    let found = judged(|review| {
        let mut other = service(review, "after", "shop-web").clone();
        other["metadata"]["name"] = "shop-admin".into();
        other["spec"]["selector"]["color"] = "bleu".into();
        add(review, "after", other);
    });
    finds(&found, "entry", Level::Caution, "Service/shop-admin:80");

    // The same port by its number.
    let found = judged(|review| {
        service(review, "after", "shop-web")["spec"]["ports"][0]["targetPort"] = 9898.into();
    });
    assert_eq!(found.len(), 1, "{found:#?}");
    let found = judged(|review| {
        service(review, "after", "shop-web")["spec"]["ports"][0]["targetPort"] = 9899.into();
    });
    finds(&found, "entry-gap", Level::Caution, "9899 がありません");
}

/// A Service with one more port, on both sides, and its Pods with it.
fn two_ports(review: &mut Value, port: &Value) {
    for side in ["before", "after"] {
        let mut asked = port.clone();
        asked["targetPort"] = port["name"].clone();
        let service = &mut service(review, side, "shop-web")["spec"];
        service["type"] = "LoadBalancer".into();
        service["ports"].as_array_mut().unwrap().push(asked);
        let mut open = port.clone();
        open.as_object_mut().unwrap().remove("port");
        open["containerPort"] = port["port"].clone();
        let web = container(review, side, "shop-web-blue");
        web["ports"].as_array_mut().unwrap().push(open);
    }
}

#[test]
fn each_port_can_break_alone() {
    let quic = json!({"name": "quic", "port": 80, "protocol": "UDP"});
    let metrics = json!({"name": "metrics", "port": 9797});
    // TCP on the same number still works.
    let found = judged(|review| {
        two_ports(review, &quic);
        container(review, "after", "shop-web-blue")["ports"][1]["name"] = "h3".into();
    });
    finds(
        &found,
        "entry",
        Level::Stop,
        "Service/shop-web:80/UDP: shop-web-blue →",
    );

    // The number changes as well, so that nothing has the old name.
    let found = judged(|review| {
        two_ports(review, &metrics);
        let main = &mut service(review, "after", "shop-web")["spec"]["ports"][0];
        main["port"] = 8080.into();
        main["targetPort"] = "web".into();
    });
    finds(
        &found,
        "entry",
        Level::Stop,
        "Service/shop-web:80: shop-web-blue →",
    );

    // Behind an Ingress, only those who read the metrics notice.
    let found = judged(|review| {
        two_ports(review, &metrics);
        for side in ["before", "after"] {
            service(review, side, "shop-web")["spec"]["type"] = "ClusterIP".into();
        }
        container(review, "after", "shop-web-blue")["ports"][1]["name"] = "stats".into();
    });
    finds(
        &found,
        "entry",
        Level::Caution,
        "Service/shop-web:9797: shop-web-blue →",
    );
    assert!(!found.iter().any(|it| it.1 == Level::Stop), "{found:#?}");

    // Nobody has used a port that is new on both sides.
    let found = judged(|review| {
        two_ports(review, &metrics);
        let ports = service(review, "before", "shop-web")["spec"]["ports"].as_array_mut();
        ports.unwrap().pop();
        let ports = container(review, "before", "shop-web-blue")["ports"].as_array_mut();
        ports.unwrap().pop();
    });
    assert!(
        !found.iter().any(|it| it.0.starts_with("entry")),
        "{found:#?}"
    );
}

/// A load balancer for one Pod, and the names of a headless Service.
#[test]
fn services_for_single_pods() {
    let with = |spec: Value, edit: &dyn Fn(&mut Value)| {
        judged(|review| {
            for side in ["before", "after"] {
                add(
                    review,
                    side,
                    json!({"apiVersion": "v1", "kind": "Service", "metadata": {"name": "db-0"}, "spec": spec}),
                );
            }
            edit(service(review, "after", "db-0"));
        })
    };
    let own = json!({"type": "LoadBalancer", "selector": {"statefulset.kubernetes.io/pod-name": "shop-db-0"},
        "ports": [{"port": 5432, "targetPort": 5432}]});
    let found = with(own, &|own| {
        own["spec"]["ports"][0]["targetPort"] = "pg".into();
    });
    finds(&found, "entry", Level::Stop, "targetPort pg: shop-db");

    let names = json!({"clusterIP": "None", "selector": {"app.kubernetes.io/name": "db"}, "ports": [{"port": 5432}]});
    let found = with(names, &|names| {
        names["spec"]["selector"]["app.kubernetes.io/name"] = "bd".into();
    });
    finds(
        &found,
        "entry",
        Level::Caution,
        "Service/db-0: 合う Pod がなくなります",
    );
}

/// Both sides fit in the end, but the Service turns first.
#[test]
fn a_service_that_turns_before_its_pods() {
    let port = |name: &'static str, to: Value| {
        judged(move |review| {
            let workload = if name == "shop-web" {
                "shop-web-blue"
            } else {
                name
            };
            service(review, "after", name)["spec"]["ports"][0]["targetPort"] = to.clone();
            let port = &mut container(review, "after", workload)["ports"][0];
            match to.as_u64() {
                Some(_) => port["containerPort"] = to,
                None => port["name"] = to,
            }
        })
    };
    let missing = "いまの Pod に、このポートがありません";
    for to in [json!("web"), json!(8080)] {
        finds(&port("shop-web", to), "entry-gap", Level::Stop, missing);
    }
    let found = port("shop-api", json!("web"));
    finds(&found, "entry-gap", Level::Caution, missing);

    let found = judged(|review| {
        service(review, "after", "shop-web")["spec"]["selector"]["part"] = "shop".into();
        let web = object(review, "after", "shop-web-blue");
        web["spec"]["template"]["metadata"]["labels"]["part"] = "shop".into();
    });
    finds(
        &found,
        "entry-gap",
        Level::Stop,
        "いまの Pod に、このラベルがありません",
    );
}

#[test]
fn what_stands_beside_the_program_counts_as_well() {
    let found = judged(|review| {
        let api = object(review, "after", "shop-api");
        let containers = &mut api["spec"]["template"]["spec"]["containers"];
        let proxy = json!({"name": "proxy", "image": "example.com/proxy:latest"});
        containers.as_array_mut().unwrap().push(proxy);
    });
    finds(&found, "image", Level::Caution, "example.com/proxy:latest");

    let found = judged(|review| {
        container(review, "after", "shop-api")["readinessProbe"] = Value::Null;
    });
    finds(&found, "readiness", Level::Caution, "shop-api");
    let found = judged(|review| {
        for side in ["before", "after"] {
            container(review, side, "shop-api")["readinessProbe"] = Value::Null;
        }
    });
    finds(&found, "readiness", Level::Note, "shop-api");
}

/// The other half has a Service of its own, and the two change places.
#[test]
fn two_services_that_change_places() {
    let assessment = assessed(|review| {
        for (side, colors) in [("before", ["blue", "green"]), ("after", ["green", "blue"])] {
            for name in ["shop-web-blue", "shop-web-green"] {
                object(review, side, name)["spec"]["replicas"] = 3.into();
            }
            let mut preview = service(review, side, "shop-web").clone();
            preview["metadata"]["name"] = "shop-preview".into();
            preview["spec"]["type"] = "ClusterIP".into();
            preview["spec"]["selector"]["color"] = colors[1].into();
            add(review, side, preview);
            service(review, side, "shop-web")["spec"]["selector"]["color"] = colors[0].into();
        }
    });
    assert_eq!(
        assessment.phase.title(),
        "入口を shop-web-blue から shop-web-green へ切り替え"
    );
}

/// Only what stops loses anything, and what is not counted is said to be so.
#[test]
fn the_load_of_what_stops() {
    let found = judged(|review| {
        let web = &mut container(review, "after", "shop-web-blue")["image"];
        *web = "ghcr.io/stefanprodan/podinfo:7.2.0".into();
    });
    finds(&found, "load", Level::Note, "shop-web-blue: ");

    let found = judged(|review| {
        let web = &mut container(review, "after", "shop-web-blue")["image"];
        *web = "ghcr.io/stefanprodan/podinfo:7.2.0".into();
        let counts = &mut review["live"]["known"]["load"]["counts"]["known"];
        let counts = counts.as_object_mut().unwrap();
        counts.retain(|pod, _| !pod.starts_with("shop-web-blue"));
    });
    finds(&found, "load", Level::Unknown, "数がない: shop-web-blue");
}
