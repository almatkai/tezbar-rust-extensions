//! Microsoft Azure: services by category, opened in the Azure Portal.
use crate::kit::{self, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PORTAL: &str = "https://portal.azure.com";

/// Categories with their services: the name and the resource type whose list the portal shows. A
/// value with a `#` is the address of a page that is not a list of resources.
const SERVICES: &[(&str, &[(&str, &str)])] = &[
    ("General", &[
        ("All Resources", "#browse/all"),
        ("Resource Groups", "#browse/resourcegroups"),
        ("Subscriptions", "#view/Microsoft_Azure_Billing/SubscriptionsBladeV2"),
        ("Marketplace", "#view/Microsoft_Azure_Marketplace/MarketplaceOffersBlade"),
        ("Cost Management and Billing", "#view/Microsoft_Azure_GTM/ModernBillingMenuBlade"),
        ("Service Health", "#view/Microsoft_Azure_Health/AzureHealthBrowseBlade"),
        ("Help and Support", "#view/Microsoft_Azure_Support/HelpAndSupportBlade"),
        ("Advisor", "#view/Microsoft_Azure_Expert/AdvisorMenuBlade"),
        ("Dashboards", "Microsoft.Portal/dashboards"),
    ]),
    ("Compute", &[
        ("Virtual Machines", "Microsoft.Compute/VirtualMachines"),
        ("Virtual Machine Scale Sets", "Microsoft.Compute/virtualMachineScaleSets"),
        ("App Services", "Microsoft.Web/sites"),
        ("App Service Plans", "Microsoft.Web/serverFarms"),
        ("Function App", "Microsoft.Web/sites/kind/functionapp"),
        ("Batch Accounts", "Microsoft.Batch/batchAccounts"),
        ("Disks", "Microsoft.Compute/disks"),
        ("Snapshots", "Microsoft.Compute/snapshots"),
        ("Images", "Microsoft.Compute/images"),
        ("Availability Sets", "Microsoft.Compute/availabilitySets"),
        ("Azure Virtual Desktop", "Microsoft.DesktopVirtualization/hostpools"),
        ("Service Fabric Clusters", "Microsoft.ServiceFabric/clusters"),
    ]),
    ("Containers", &[
        ("Kubernetes Services", "Microsoft.ContainerService/managedClusters"),
        ("Container Registries", "Microsoft.ContainerRegistry/registries"),
        ("Container Instances", "Microsoft.ContainerInstance/containerGroups"),
        ("Container Apps", "Microsoft.App/containerApps"),
        ("Container Apps Environments", "Microsoft.App/managedEnvironments"),
        ("Red Hat OpenShift Clusters", "Microsoft.RedHatOpenShift/OpenShiftClusters"),
    ]),
    ("Networking", &[
        ("Virtual Networks", "Microsoft.Network/virtualNetworks"),
        ("Load Balancers", "Microsoft.Network/loadBalancers"),
        ("Application Gateways", "Microsoft.Network/applicationGateways"),
        ("Virtual Network Gateways", "Microsoft.Network/virtualNetworkGateways"),
        ("Network Security Groups", "Microsoft.Network/NetworkSecurityGroups"),
        ("Network Interfaces", "Microsoft.Network/networkInterfaces"),
        ("Public IP Addresses", "Microsoft.Network/publicIPAddresses"),
        ("DNS Zones", "Microsoft.Network/dnsZones"),
        ("Private DNS Zones", "Microsoft.Network/privateDnsZones"),
        ("Private Endpoints", "Microsoft.Network/privateEndpoints"),
        ("Front Door and CDN Profiles", "Microsoft.Cdn/profiles"),
        ("Traffic Manager Profiles", "Microsoft.Network/trafficManagerProfiles"),
        ("ExpressRoute Circuits", "Microsoft.Network/expressRouteCircuits"),
        ("Firewalls", "Microsoft.Network/azureFirewalls"),
        ("Bastions", "Microsoft.Network/bastionHosts"),
        ("NAT Gateways", "Microsoft.Network/natGateways"),
        ("Route Tables", "Microsoft.Network/routeTables"),
        ("Virtual WANs", "Microsoft.Network/virtualWans"),
        ("Network Watcher", "Microsoft.Network/networkWatchers"),
    ]),
    ("Storage", &[
        ("Storage Accounts", "Microsoft.Storage/StorageAccounts"),
        ("Recovery Services Vaults", "Microsoft.RecoveryServices/vaults"),
        ("Backup Vaults", "Microsoft.DataProtection/BackupVaults"),
        ("Azure NetApp Files", "Microsoft.NetApp/netAppAccounts"),
        ("Data Box", "Microsoft.DataBox/jobs"),
        ("Storage Sync Services", "Microsoft.StorageSync/storageSyncServices"),
    ]),
    ("Databases", &[
        ("SQL Databases", "Microsoft.Sql/servers/databases"),
        ("SQL Servers", "Microsoft.Sql/servers"),
        ("SQL Managed Instances", "Microsoft.Sql/managedInstances"),
        ("Azure Cosmos DB", "Microsoft.DocumentDb/databaseAccounts"),
        ("Azure Database for PostgreSQL", "Microsoft.DBforPostgreSQL/flexibleServers"),
        ("Azure Database for MySQL", "Microsoft.DBforMySQL/flexibleServers"),
        ("Azure Cache for Redis", "Microsoft.Cache/Redis"),
        ("Azure Managed Redis", "Microsoft.Cache/redisEnterprise"),
        ("Database Migration Services", "Microsoft.DataMigration/services"),
    ]),
    ("Analytics", &[
        ("Azure Synapse Analytics", "Microsoft.Synapse/workspaces"),
        ("Azure Databricks", "Microsoft.Databricks/workspaces"),
        ("Data Factories", "Microsoft.DataFactory/factories"),
        ("Azure Data Explorer Clusters", "Microsoft.Kusto/clusters"),
        ("Event Hubs", "Microsoft.EventHub/namespaces"),
        ("Stream Analytics Jobs", "Microsoft.StreamAnalytics/StreamingJobs"),
        ("HDInsight Clusters", "Microsoft.HDInsight/clusters"),
        ("Log Analytics Workspaces", "Microsoft.OperationalInsights/workspaces"),
        ("Microsoft Purview Accounts", "Microsoft.Purview/accounts"),
        ("Power BI Embedded", "Microsoft.PowerBIDedicated/capacities"),
        ("Analysis Services", "Microsoft.AnalysisServices/servers"),
    ]),
    ("AI and Machine Learning", &[
        ("AI Services", "Microsoft.CognitiveServices/accounts"),
        ("Azure AI Search", "Microsoft.Search/searchServices"),
        ("Azure Machine Learning", "Microsoft.MachineLearningServices/workspaces"),
        ("Bot Services", "Microsoft.BotService/botServices"),
    ]),
    ("Integration", &[
        ("Logic Apps", "Microsoft.Logic/workflows"),
        ("Service Bus", "Microsoft.ServiceBus/namespaces"),
        ("API Management Services", "Microsoft.ApiManagement/service"),
        ("Event Grid Topics", "Microsoft.EventGrid/topics"),
        ("Event Grid System Topics", "Microsoft.EventGrid/systemTopics"),
        ("Relays", "Microsoft.Relay/namespaces"),
        ("App Configuration", "Microsoft.AppConfiguration/configurationStores"),
        ("Integration Accounts", "Microsoft.Logic/integrationAccounts"),
    ]),
    ("Web and Mobile", &[
        ("Static Web Apps", "Microsoft.Web/staticSites"),
        ("App Service Certificates", "Microsoft.CertificateRegistration/certificateOrders"),
        ("App Service Domains", "Microsoft.DomainRegistration/domains"),
        ("SignalR", "Microsoft.SignalRService/SignalR"),
        ("Web PubSub", "Microsoft.SignalRService/WebPubSub"),
        ("Notification Hubs", "Microsoft.NotificationHubs/namespaces/notificationHubs"),
        ("Communication Services", "Microsoft.Communication/CommunicationServices"),
        ("Azure Maps Accounts", "Microsoft.Maps/accounts"),
    ]),
    ("Identity and Security", &[
        ("Microsoft Entra ID", "#view/Microsoft_AAD_IAM/ActiveDirectoryMenuBlade/~/Overview"),
        ("App Registrations", "#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade"),
        ("Enterprise Applications", "#view/Microsoft_AAD_IAM/StartboardApplicationsMenuBlade/~/AppAppsPreview"),
        ("Users", "#view/Microsoft_AAD_UsersAndTenants/UserManagementMenuBlade/~/AllUsers"),
        ("Groups", "#view/Microsoft_AAD_IAM/GroupsManagementMenuBlade/~/AllGroups"),
        ("Key Vaults", "Microsoft.KeyVault/vaults"),
        ("Managed Identities", "Microsoft.ManagedIdentity/userAssignedIdentities"),
        ("Microsoft Defender for Cloud", "#view/Microsoft_Azure_Security/SecurityMenuBlade"),
        ("Microsoft Sentinel", "#browse/microsoft.securityinsightsarg%2Fsentinel"),
        ("Azure AD B2C", "Microsoft.AzureActiveDirectory/b2cDirectories"),
    ]),
    ("Monitoring and Management", &[
        ("Monitor", "#view/Microsoft_Azure_Monitoring/AzureMonitoringBrowseBlade"),
        ("Application Insights", "Microsoft.Insights/components"),
        ("Alerts", "#view/Microsoft_Azure_Monitoring/AzureMonitoringBrowseBlade/~/alertsV2"),
        ("Policy", "#view/Microsoft_Azure_Policy/PolicyMenuBlade"),
        ("Automation Accounts", "Microsoft.Automation/automationAccounts"),
        ("Azure Managed Grafana", "Microsoft.Dashboard/grafana"),
        ("Azure Arc Machines", "Microsoft.HybridCompute/machines"),
        ("Managed Applications", "Microsoft.Solutions/applications"),
    ]),
    ("Internet of Things", &[
        ("IoT Hub", "Microsoft.Devices/IotHubs"),
        ("IoT Hub Device Provisioning Services", "Microsoft.Devices/ProvisioningServices"),
        ("IoT Central Applications", "Microsoft.IoTCentral/IoTApps"),
        ("Azure Digital Twins", "Microsoft.DigitalTwins/digitalTwinsInstances"),
    ]),
    ("Developer Tools", &[
        ("DevTest Labs", "Microsoft.DevTestLab/labs"),
        ("Dev Centers", "Microsoft.DevCenter/devcenters"),
        ("Azure DevOps Organizations", "https://dev.azure.com"),
        ("Load Testing", "Microsoft.LoadTestService/loadTests"),
    ]),
];

fn address(target: &str) -> String {
    match target {
        page if page.starts_with("https://") => page.to_owned(),
        page if page.starts_with('#') => format!("{PORTAL}/{page}"),
        kind => format!("{PORTAL}/#view/HubsExtension/BrowseResource/resourceType/{}", sdk::encode_component(kind)),
    }
}

struct Console;

impl App for Console {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, _screen: &Value, view: &mut View) -> Page {
        let mut children: Vec<Value> = SERVICES
            .iter()
            .map(|(category, services)| {
                let rows = services
                    .iter()
                    .map(|(name, target)| {
                        let url = address(target);
                        let actions = vec![view.action("Open in Azure Portal", "open", url.as_str()), kit::copy(view, "Copy Link", &url, "Copied link")];
                        Row { id: name, title: name, icon: kit::icon("globe", "blue"), keywords: vec![(*category).to_owned()], actions, ..Row::default() }.build()
                    })
                    .collect();
                ui::section(category, rows)
            })
            .collect();
        let portal = view.action("Open Azure Portal", "open", PORTAL);
        children.push(ui::empty("List.EmptyView", "No Such Service", "The search of the Azure Portal knows every service.", &[portal]));
        Page::new("Azure Services", kit::list(children, json!({"searchBarPlaceholder": "Filter services by name"})))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Console, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use tezbar_port_kit::web;

    #[test]
    fn every_service_has_its_own_name_and_a_good_address() {
        let all: Vec<_> = SERVICES.iter().flat_map(|(_, services)| services.iter()).collect();
        assert_eq!(all.iter().map(|(name, _)| name).collect::<HashSet<_>>().len(), all.len());
        for (name, target) in all {
            assert!(web::safe_link(&address(target)).is_some(), "{name}");
        }
        assert_eq!(address("Microsoft.KeyVault/vaults"), "https://portal.azure.com/#view/HubsExtension/BrowseResource/resourceType/Microsoft.KeyVault%2Fvaults");
    }
}
