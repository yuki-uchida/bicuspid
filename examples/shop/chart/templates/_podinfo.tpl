{{- /* どの役も同じ podinfo で動かす。引数は name・version・env。 */ -}}
{{- define "podinfo" -}}
metadata:
  labels: {app.kubernetes.io/name: {{ .name }}, app.kubernetes.io/instance: shop {{- with .color }}, color: {{ . }} {{- end }}}
  annotations: {prometheus.io/scrape: "true", prometheus.io/port: "9898"}
spec:
  terminationGracePeriodSeconds: 30
  topologySpreadConstraints:
    - maxSkew: 1
      topologyKey: topology.kubernetes.io/zone
      whenUnsatisfiable: ScheduleAnyway
      labelSelector: {matchLabels: {app.kubernetes.io/name: {{ .name }}}}
  containers:
    - name: {{ .name }}
      image: ghcr.io/stefanprodan/podinfo:{{ .version }}
      ports: [{name: http, containerPort: 9898}]
      env:
        {{- range $name, $value := .env }}
        - {name: {{ $name }}, value: {{ $value | quote }}}
        {{- end }}
      readinessProbe: {httpGet: {path: /readyz, port: http}, periodSeconds: 2}
      lifecycle: {preStop: {exec: {command: [sleep, "8"]}}}
      resources: {requests: {cpu: 50m, memory: 32Mi}}
{{- end -}}
