# shellcheck shell=bash
# annotate LEVEL TITLE MESSAGE prints one GitHub workflow annotation, the message's %, CR and LF
# escaped. Sourced by the CI shell scripts.
annotate() {
  local level=$1 title=$2 message=$3
  message=${message//'%'/'%25'}
  message=${message//$'\r'/'%0D'}
  message=${message//$'\n'/'%0A'}
  echo "::$level title=$title::$message"
}
