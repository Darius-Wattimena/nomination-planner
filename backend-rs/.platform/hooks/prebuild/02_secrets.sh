#!/bin/bash
# Puts the passwords from AWS Secrets Manager in a file only the planner can read, which it reads at startup
# (SECRETS_FILE in src/config.rs). They are not Beanstalk settings, so they never show up in the console or the logs.
# The same file and format as backend/.platform/hooks/prebuild/02_secrets.sh, only the reader differs: the Procfile's
# process, which Beanstalk's Amazon Linux platforms run as the user webapp, instead of Tomcat.
set -euo pipefail

secret=$(/opt/elasticbeanstalk/bin/get-config environment -k SECRET_ID || true)
if [ -z "$secret" ]; then
  echo "SECRET_ID is not set, the passwords have to be in the Beanstalk settings"
  exit 0
fi

token=$(curl -sf -X PUT http://169.254.169.254/latest/api/token -H "X-aws-ec2-metadata-token-ttl-seconds: 60")
region=$(curl -sf -H "X-aws-ec2-metadata-token: $token" http://169.254.169.254/latest/meta-data/placement/region)

# The group of the user the platform runs the Procfile as. Should it ever be missing, the file stays readable for root only
# and the planner stops at startup with "Can't read /etc/bnplanner/secrets.yml", rather than running without passwords.
if getent group webapp > /dev/null; then
  group=webapp
else
  echo "There is no group webapp on this instance, only root can read the passwords" >&2
  group=root
fi

install -d -m 750 -o root -g "$group" /etc/bnplanner
umask 027
# The secret is JSON, which the planner reads as YAML, with the same dotted keys as Spring
aws secretsmanager get-secret-value --region "$region" --secret-id "$secret" --query SecretString --output text \
  > /etc/bnplanner/secrets.yml.new
chown root:"$group" /etc/bnplanner/secrets.yml.new
chmod 640 /etc/bnplanner/secrets.yml.new
mv -f /etc/bnplanner/secrets.yml.new /etc/bnplanner/secrets.yml
echo "Wrote the passwords of $secret for the group $group"
